//! Standard library, part two: strings, regular expressions, JSON, URI coding.

use super::builtins::{arg, join, make_iter, rel};
use super::num;
use super::regexp::{self, Caps, RegExp};
use super::value::*;
use super::vm::{Vm, R};

const U: Value = Value::Undefined;

fn this_str(vm: &mut Vm, t: &Value) -> R<JsStr> {
    if t.is_nullish() {
        return Err(vm.type_error("String.prototype method called on null or undefined"));
    }
    vm.to_str(t)
}
fn is_regexp(v: &Value) -> Option<Obj> {
    v.obj().filter(|o| matches!(o.kind, Kind::RegExp(_)))
}
fn trim(s: &JsStr, start: bool, end: bool) -> JsStr {
    let v = s.view();
    let (mut a, mut b) = (0, v.len());
    while start && a < b && num::is_space(v.at(a)) {
        a += 1;
    }
    while end && b > a && num::is_space(v.at(b - 1)) {
        b -= 1;
    }
    s.slice(a, b)
}
fn cased(vm: &mut Vm, t: &Value, upper: bool, tr: bool) -> R {
    let s = this_str(vm, t)?;
    vm.reserve(s.len() * if s.as_ascii().is_some() { 2 } else { 12 })?;
    Ok(recase(&s, upper, tr).into())
}
fn recase(s: &JsStr, upper: bool, tr: bool) -> JsStr {
    if let (Some(a), false) = (s.as_ascii(), tr) {
        return JsStr::ascii(if upper { a.to_ascii_uppercase() } else { a.to_ascii_lowercase() }.as_bytes());
    }
    let mut t = s.to_string();
    if tr {
        t = if upper { t.replace('i', "İ") } else { t.replace("İ", "i").replace('I', "ı") };
    }
    JsStr::new(&if upper { t.to_uppercase() } else { t.to_lowercase() })
}
fn turkic(vm: &mut Vm, v: &Value) -> R<bool> {
    let v = if let Value::Obj(o) = v { vm.get(*o, Key::index(0))? } else { v.clone() };
    Ok(!v.is_undef() && { let s = vm.to_string(&v)?; s.starts_with("tr") || s.starts_with("az") })
}

/// Expands `$1`, `$&`, `$<name>` … in a replacement string.
fn expand(rep: &JsStr, s: &JsStr, caps: &Caps, names: &[(String, usize)], out: &mut Vec<u16>) {
    let r = rep.view();
    let (a, b) = caps[0].unwrap();
    let push = |x: usize, y: usize, out: &mut Vec<u16>| {
        let v = s.view();
        out.extend((x..y).map(|i| v.at(i)));
    };
    let mut i = 0;
    while i < r.len() {
        let c = r.at(i);
        i += 1;
        if c != b'$' as u16 || i >= r.len() {
            out.push(c);
            continue;
        }
        let d = r.at(i);
        match d as u8 as char {
            '$' => out.push(d),
            '&' => push(a, b, out),
            '`' => push(0, a, out),
            '\'' => push(b, s.len(), out),
            '0'..='9' => {
                let d1 = d as usize - 48;
                let two = (i + 1 < r.len()).then(|| r.at(i + 1)).filter(|c| (48..58).contains(c)).map(|c| d1 * 10 + c as usize - 48);
                let n = match two {
                    Some(n) if n > 0 && n < caps.len() => {
                        i += 1;
                        n
                    }
                    _ if d1 > 0 && d1 < caps.len() => d1,
                    _ => {
                        out.push(c);
                        out.push(d);
                        i += 1;
                        continue;
                    }
                };
                if let Some((x, y)) = caps[n] {
                    push(x, y, out);
                }
            }
            '<' if !names.is_empty() => {
                let rest = rep.slice(i + 1, rep.len());
                let Some(e) = rest.find(&JsStr::ascii(b">"), 0) else {
                    out.push(c);
                    continue;
                };
                let name = rest.slice(0, e).to_string();
                if let Some((x, y)) = names.iter().filter(|n| n.0 == name).find_map(|n| caps[n.1]) {
                    push(x, y, out);
                }
                i += e + 1;
            }
            _ => {
                out.push(c);
                continue;
            }
        }
        i += 1;
    }
}

impl Vm {
    pub fn regexp(&mut self, source: &JsStr, flags: &JsStr) -> R {
        let f = flags.to_string();
        self.reserve(source.len() * 100)?;
        let prog = regexp::compile(source, &f).map_err(|m| self.error(self.p.syntax_error, &m))?;
        let p = self.proto_for(self.p.regexp)?;
        let o = self.heap.alloc(Some(p), Kind::RegExp(Box::new(RegExp { source: source.clone(), flags: f, prog })));
        o.m().props.set(Key::last_index, Prop::data(Value::Num(0.0), W));
        Ok(o.into())
    }
    fn last_index(&mut self, o: Obj) -> R<f64> {
        if let Some(Prop { slot: Slot::V(Value::Num(n)), .. }) = o.props.get(Key::last_index) {
            return Ok(*n);
        }
        let v = self.get(o, Key::last_index)?;
        self.to_int(&v)
    }
    /// One step of `RegExp.prototype.exec`, updating `lastIndex`.
    fn re_exec(&mut self, o: Obj, s: &JsStr) -> R<Option<Caps>> {
        let Kind::RegExp(r) = &o.kind else { return Err(self.type_error("Receiver is not a RegExp")) };
        let sticky = r.flags.contains('y');
        let stateful = sticky || r.flags.contains('g');
        let from = if stateful { self.last_index(o)? } else { 0.0 };
        let m = if from > s.len() as f64 || from < 0.0 { None } else { r.prog.exec(s, from as usize, sticky) };
        if stateful {
            let to = m.as_ref().map_or(0, |c| c[0].unwrap().1);
            self.set(o, Key::last_index, Value::from(to))?;
        }
        Ok(m)
    }
    fn match_array(&mut self, o: Obj, s: &JsStr, c: &Caps) -> Value {
        let Kind::RegExp(r) = &o.kind else { unreachable!() };
        let item = |c: &Option<(usize, usize)>| c.map_or(U, |(a, b)| Value::Str(s.slice(a, b)));
        let a = self.array(c.iter().map(item).collect());
        let m = a.obj().unwrap();
        let mut groups = U;
        if !r.prog.names.is_empty() {
            let g = self.heap.alloc(None, Kind::Ordinary);
            for (n, i) in &r.prog.names {
                let v = item(&c[*i]);
                if !v.is_undef() || g.props.get(Key::new(n)).is_none() {
                    g.m().props.set(Key::new(n), Prop::data(v, WEC));
                }
            }
            groups = g.into();
        }
        let p = &mut m.m().props;
        p.set(Key::index_, Prop::data(Value::from(c[0].unwrap().0), WEC));
        p.set(Key::input, Prop::data(Value::Str(s.clone()), WEC));
        p.set(Key::groups, Prop::data(groups, WEC));
        if r.flags.contains('d') {
            let v = c.iter().map(|c| c.map_or(U, |(a, b)| self.array(vec![Value::from(a), Value::from(b)]))).collect();
            let v = self.array(v);
            m.m().props.set(Key::indices, Prop::data(v, WEC));
        }
        a
    }
    /// `exec` as seen by script: honours an overridden `exec` method.
    fn exec_result(&mut self, o: Obj, s: &JsStr) -> R {
        let f = self.get(o, Key::exec)?;
        if f.callable() && !matches!(f.obj().map(|f| &f.data().kind), Some(Kind::Native { name: Key::exec, .. })) {
            return self.call(&f, &o.into(), &[s.clone().into()]);
        }
        Ok(match self.re_exec(o, s)? {
            Some(c) => self.match_array(o, s, &c),
            None => Value::Null,
        })
    }
    /// All matches of a global regex, or the first one otherwise.
    fn all_matches(&mut self, o: Obj, s: &JsStr) -> R<Vec<Caps>> {
        let Kind::RegExp(r) = &o.kind else { unreachable!() };
        if !r.flags.contains('g') {
            return Ok(self.re_exec(o, s)?.into_iter().collect());
        }
        let (prog, sticky) = (r.prog.clone(), r.flags.contains('y'));
        self.set(o, Key::last_index, Value::Num(0.0))?;
        let (mut at, mut out) = (0, vec![]);
        while let Some(c) = prog.exec(s, at, sticky) {
            let (a, b) = c[0].unwrap();
            at = if a == b { b + 1 } else { b };
            if out.len() & 0xffff == 0xffff {
                self.reserve(0)?;
            }
            out.push(c);
            if at > s.len() {
                break;
            }
        }
        Ok(out)
    }

    fn replace(&mut self, t: &Value, a: &[Value], all: bool) -> R {
        let (pat, rep) = (arg(a, 0), arg(a, 1));
        let s = this_str(self, t)?;
        let (matches, names) = if let Some(re) = is_regexp(&pat) {
            let Kind::RegExp(r) = &re.kind else { unreachable!() };
            if all && !r.flags.contains('g') {
                return Err(self.type_error("replaceAll must be called with a global RegExp"));
            }
            let names = r.prog.names.clone();
            (self.all_matches(re, &s)?, names)
        } else {
            if pat.obj().is_some() {
                if let Some(f) = self.method_of(&pat, Key::sym_replace)? {
                    return self.call(&f, &pat, &[s.into(), rep]);
                }
            }
            let p = self.to_str(&pat)?;
            let (mut at, mut v) = (0, vec![]);
            while let Some(i) = s.find(&p, at) {
                if v.len() & 0xffff == 0xffff {
                    self.reserve(0)?;
                }
                v.push(vec![Some((i, i + p.len()))]);
                at = i + p.len().max(1);
                if !all || at > s.len() {
                    break;
                }
            }
            (v, vec![])
        };
        if matches.is_empty() {
            return Ok(s.into());
        }
        let rep_s = if rep.callable() { None } else { Some(self.to_str(&rep)?) };
        let simple = rep_s.as_ref().is_some_and(|r| r.find(&JsStr::ascii(b"$"), 0).is_none());
        let mut parts = vec![];
        let mut last = 0;
        let (mut total, mut seen) = (s.len(), 0);
        for c in &matches {
            // Every piece may be as long as the whole text.
            total += parts.last().map_or(0, JsStr::len);
            if total > 1 << 29 {
                return Err(self.range_error("Invalid string length"));
            }
            if total - seen > 1 << 20 {
                self.reserve(total * 2)?;
                seen = total;
            }
            let (x, y) = c[0].unwrap();
            parts.push(s.slice(last, x));
            last = y;
            parts.push(match &rep_s {
                Some(r) if simple => r.clone(),
                Some(r) => {
                    let mut out = vec![];
                    expand(r, &s, c, &names, &mut out);
                    JsStr::utf16(&out)
                }
                None => {
                    let mut args: Vec<Value> = c.iter().map(|c| c.map_or(U, |(a, b)| Value::Str(s.slice(a, b)))).collect();
                    args.push(Value::from(x));
                    args.push(s.clone().into());
                    if !names.is_empty() {
                        let g = self.object();
                        for (n, i) in &names {
                            g.m().props.set(Key::new(n), Prop::data(args[*i].clone(), WEC));
                        }
                        args.push(g.into());
                    }
                    let r = self.call(&rep, &U, &args)?;
                    self.to_str(&r)?
                }
            });
        }
        parts.push(s.slice(last, s.len()));
        join(self, &parts, &JsStr::ascii(b"")).map(Value::Str)
    }

    fn split(&mut self, t: &Value, a: &[Value]) -> R {
        let s = this_str(self, t)?;
        let sep = arg(a, 0);
        let lim = if arg(a, 1).is_undef() { usize::MAX } else { self.to_int32(&a[1])? as u32 as usize };
        let mut out = vec![];
        if let Some(re) = is_regexp(&sep) {
            let Kind::RegExp(r) = &re.kind else { unreachable!() };
            let prog = r.prog.clone();
            if s.len() == 0 {
                if prog.exec(&s, 0, true).is_none() {
                    out.push(Value::Str(s));
                }
                return Ok(self.array(out));
            }
            let (mut last, mut at) = (0, 0);
            while at < s.len() && out.len() < lim {
                let Some(c) = prog.exec(&s, at, false) else { break };
                let (x, y) = c[0].unwrap();
                if x >= s.len() {
                    break;
                }
                if x == y && x == last {
                    at = x + 1;
                    continue;
                }
                if out.len() & 0xffff == 0xffff {
                    self.reserve(0)?;
                }
                out.push(Value::Str(s.slice(last, x)));
                out.extend(c[1..].iter().map(|c| c.map_or(U, |(a, b)| Value::Str(s.slice(a, b)))));
                last = y;
                at = y;
            }
            out.push(Value::Str(s.slice(last, s.len())));
        } else if sep.is_undef() {
            out.push(Value::Str(s));
        } else if let (Value::Obj(_), Some(f)) = (&sep, self.method_of(&sep, Key::sym_split)?) {
            return self.call(&f, &sep, &[s.into(), arg(a, 1)]);
        } else {
            let sep = self.to_str(&sep)?;
            if sep.len() == 0 {
                self.reserve(s.len().min(lim) * size_of::<Value>())?;
                let v = s.view();
                out.extend((0..v.len().min(lim)).map(|i| Value::Str(Key::char_str(v.at(i)))));
            } else {
                let mut last = 0;
                while let Some(i) = s.find(&sep, last) {
                    if out.len() & 0xffff == 0xffff {
                        self.reserve(0)?;
                    }
                    out.push(Value::Str(s.slice(last, i)));
                    last = i + sep.len();
                    if out.len() >= lim {
                        break;
                    }
                }
                out.push(Value::Str(s.slice(last, s.len())));
            }
        }
        out.truncate(lim);
        Ok(self.array(out))
    }
}

pub fn install(vm: &mut Vm) {
    string(vm);
    regex(vm);
    json(vm);
    uri(vm);
}

fn string(vm: &mut Vm) {
    let p = vm.p.string;
    let c = vm.ctor("String", 1, p, |vm, _, a| {
        let s = match a.first() {
            None => JsStr::ascii(b""),
            Some(Value::Sym(k)) if vm.new_target.is_undef() => JsStr::new(&format!("Symbol({k})")),
            Some(v) => vm.to_str(v)?,
        };
        if vm.new_target.is_undef() {
            return Ok(s.into());
        }
        let p = vm.proto_for(vm.p.string)?;
        Ok(vm.heap.alloc(Some(p), Kind::Primitive(s.into())).into())
    });
    vm.def(c, "fromCharCode", 1, |vm, _, a| {
        if let [Value::Num(n)] = a {
            return Ok(Key::char_str(num::to_int32(*n) as u16).into());
        }
        let v = a.iter().map(|v| Ok(vm.to_int32(v)? as u16)).collect::<R<Vec<_>>>()?;
        Ok(JsStr::utf16(&v).into())
    });
    vm.def(c, "fromCodePoint", 1, |vm, _, a| {
        let mut out = vec![];
        for v in a {
            let n = vm.to_number(v)?;
            if n.fract() != 0.0 || !(0.0..=1114111.0).contains(&n) {
                return Err(vm.range_error(format!("Invalid code point {}", num::to_string(n))));
            }
            let n = n as u32;
            if n > 0xffff {
                out.push((0xd800 + ((n - 0x10000) >> 10)) as u16);
                out.push((0xdc00 + ((n - 0x10000) & 0x3ff)) as u16);
            } else {
                out.push(n as u16);
            }
        }
        Ok(JsStr::utf16(&out).into())
    });
    vm.def(c, "raw", 1, |vm, _, a| {
        let r = vm.get_v(&arg(a, 0), Key::raw)?;
        let r = vm.to_object(&r)?;
        let parts = vm.list_of(&r.into())?;
        let mut out = vec![];
        for (i, s) in parts.iter().enumerate() {
            out.push(vm.to_str(s)?);
            if let (Some(v), true) = (a.get(i + 1), i + 1 < parts.len()) {
                out.push(vm.to_str(v)?);
            }
        }
        join(vm, &out, &JsStr::ascii(b"")).map(Value::Str)
    });
    fn value_of(vm: &mut Vm, t: &Value, _: &[Value]) -> R {
        match (t, t.obj().map(|o| &o.data().kind)) {
            (Value::Str(s), _) | (_, Some(Kind::Primitive(Value::Str(s)))) => Ok(s.clone().into()),
            _ => Err(vm.type_error("String.prototype.toString requires that 'this' be a String")),
        }
    }
    vm.def(p, "toString", 0, value_of);
    vm.def(p, "valueOf", 0, value_of);
    vm.def(p, "charAt", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let i = vm.to_int(&arg(a, 0))?;
        Ok(if i >= 0.0 && i < s.len() as f64 { Key::char_str(s.at(i as usize)).into() } else { "".into() })
    });
    vm.def(p, "charCodeAt", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let i = if let Some(Value::Num(n)) = a.first() { if n.is_nan() { 0.0 } else { n.trunc() } } else { vm.to_int(&arg(a, 0))? };
        Ok(Value::Num(if i >= 0.0 && i < s.len() as f64 { s.at(i as usize) as f64 } else { f64::NAN }))
    });
    vm.def(p, "codePointAt", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let i = vm.to_int(&arg(a, 0))?;
        if i < 0.0 || i >= s.len() as f64 {
            return Ok(U);
        }
        let (i, v) = (i as usize, s.view());
        let c = v.at(i) as u32;
        if (0xd800..0xdc00).contains(&c) && i + 1 < v.len() && (0xdc00..0xe000).contains(&v.at(i + 1)) {
            return Ok(Value::Num((0x10000 + ((c - 0xd800) << 10) + (v.at(i + 1) as u32 - 0xdc00)) as f64));
        }
        Ok(Value::Num(c as f64))
    });
    vm.def(p, "at", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let i = vm.to_int(&arg(a, 0))?;
        let i = if i < 0.0 { s.len() as f64 + i } else { i };
        Ok(if i >= 0.0 && i < s.len() as f64 { Key::char_str(s.at(i as usize)).into() } else { U })
    });
    fn no_regex(vm: &mut Vm, a: &[Value], n: &str) -> R<JsStr> {
        if is_regexp(&arg(a, 0)).is_some() {
            return Err(vm.type_error(format!("First argument to String.prototype.{n} must not be a regular expression")));
        }
        vm.to_str(&arg(a, 0))
    }
    vm.def(p, "indexOf", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let x = vm.to_str(&arg(a, 0))?;
        let from = vm.to_int(&arg(a, 1))?.clamp(0.0, s.len() as f64) as usize;
        Ok(Value::Num(s.find(&x, from).map_or(-1.0, |i| i as f64)))
    });
    vm.def(p, "lastIndexOf", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let x = vm.to_str(&arg(a, 0))?;
        let n = vm.to_number(&arg(a, 1))?;
        let Some(max) = s.len().checked_sub(x.len()) else { return Ok(Value::Num(-1.0)) };
        let from = if n.is_nan() { max } else { n.clamp(0.0, max as f64) as usize };
        let (v, w) = (s.view(), x.view());
        Ok(Value::Num((0..=from).rev().find(|i| (0..w.len()).all(|k| v.at(i + k) == w.at(k))).map_or(-1.0, |i| i as f64)))
    });
    vm.def(p, "includes", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let x = no_regex(vm, a, "includes")?;
        let from = vm.to_int(&arg(a, 1))?.clamp(0.0, s.len() as f64) as usize;
        Ok(s.find(&x, from).is_some().into())
    });
    vm.def(p, "startsWith", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let x = no_regex(vm, a, "startsWith")?;
        let from = vm.to_int(&arg(a, 1))?.clamp(0.0, s.len() as f64) as usize;
        let (v, w) = (s.view(), x.view());
        Ok((from + w.len() <= v.len() && (0..w.len()).all(|k| v.at(from + k) == w.at(k))).into())
    });
    vm.def(p, "endsWith", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let x = no_regex(vm, a, "endsWith")?;
        let end = if arg(a, 1).is_undef() { s.len() } else { vm.to_int(&a[1])?.clamp(0.0, s.len() as f64) as usize };
        let (v, w) = (s.view(), x.view());
        Ok((w.len() <= end && (0..w.len()).all(|k| v.at(end - w.len() + k) == w.at(k))).into())
    });
    vm.def(p, "slice", 2, |vm, t, a| {
        let s = this_str(vm, t)?;
        let st = rel(vm, &arg(a, 0), s.len(), 0)?;
        let e = rel(vm, &arg(a, 1), s.len(), s.len())?;
        Ok(s.slice(st, e.max(st)).into())
    });
    vm.def(p, "substring", 2, |vm, t, a| {
        let s = this_str(vm, t)?;
        let n = s.len() as f64;
        let x = vm.to_int(&arg(a, 0))?.clamp(0.0, n) as usize;
        let y = if arg(a, 1).is_undef() { s.len() } else { vm.to_int(&a[1])?.clamp(0.0, n) as usize };
        Ok(s.slice(x.min(y), x.max(y)).into())
    });
    vm.def(p, "substr", 2, |vm, t, a| {
        let s = this_str(vm, t)?;
        let st = rel(vm, &arg(a, 0), s.len(), 0)?;
        let n = if arg(a, 1).is_undef() { s.len() } else { vm.to_int(&a[1])?.max(0.0) as usize };
        Ok(s.slice(st, st.saturating_add(n).min(s.len())).into())
    });
    vm.def(p, "toUpperCase", 0, |vm, t, _| cased(vm, t, true, false));
    vm.def(p, "toLowerCase", 0, |vm, t, _| cased(vm, t, false, false));
    vm.def(p, "toLocaleUpperCase", 0, |vm, t, a| {
        let s = this_str(vm, t)?.into();
        let tr = turkic(vm, &arg(a, 0))?;
        cased(vm, &s, true, tr)
    });
    vm.def(p, "toLocaleLowerCase", 0, |vm, t, a| {
        let s = this_str(vm, t)?.into();
        let tr = turkic(vm, &arg(a, 0))?;
        cased(vm, &s, false, tr)
    });
    vm.def(p, "trim", 0, |vm, t, _| Ok(trim(&this_str(vm, t)?, true, true).into()));
    for n in ["trimStart", "trimLeft"] {
        vm.def(p, n, 0, |vm, t, _| Ok(trim(&this_str(vm, t)?, true, false).into()));
    }
    for n in ["trimEnd", "trimRight"] {
        vm.def(p, n, 0, |vm, t, _| Ok(trim(&this_str(vm, t)?, false, true).into()));
    }
    fn pad(vm: &mut Vm, t: &Value, a: &[Value], start: bool) -> R {
        let s = this_str(vm, t)?;
        let n = vm.to_int(&arg(a, 0))?;
        let f = if arg(a, 1).is_undef() { JsStr::ascii(b" ") } else { vm.to_str(&a[1])? };
        if n <= s.len() as f64 || f.len() == 0 {
            return Ok(s.into());
        }
        if n > (1 << 29) as f64 {
            return Err(vm.range_error("Invalid string length"));
        }
        vm.reserve(n as usize * 4)?;
        let v = f.view();
        let fill = JsStr::utf16(&(0..n as usize - s.len()).map(|i| v.at(i % v.len())).collect::<Vec<_>>());
        Ok(if start { fill.concat(&s) } else { s.concat(&fill) }.into())
    }
    vm.def(p, "padStart", 2, |vm, t, a| pad(vm, t, a, true));
    vm.def(p, "padEnd", 2, |vm, t, a| pad(vm, t, a, false));
    vm.def(p, "repeat", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let n = vm.to_int(&arg(a, 0))?;
        if n < 0.0 || n * s.len() as f64 > (1 << 29) as f64 {
            return Err(vm.range_error(format!("Invalid count value: {}", num::to_string(n))));
        }
        if s.len() == 0 {
            return Ok(s.into());
        }
        vm.reserve(n as usize * s.len() * 2)?;
        Ok(s.repeat(n as usize).into())
    });
    vm.def(p, "concat", 1, |vm, t, a| {
        let mut s = this_str(vm, t)?;
        for v in a {
            let x = vm.to_str(v)?;
            s = vm.concat(&s, &x)?;
        }
        Ok(s.into())
    });
    vm.def(p, "localeCompare", 1, |vm, t, a| {
        let s = this_str(vm, t)?.to_string();
        let x = vm.to_string(&arg(a, 0))?;
        Ok(Value::Num(super::intl::compare(&s, &x) as i32 as f64))
    });
    vm.def(p, "normalize", 0, |vm, t, a| {
        let s = this_str(vm, t)?;
        let f = if arg(a, 0).is_undef() { "NFC".into() } else { vm.to_string(&a[0])? };
        if s.as_ascii().is_some() {
            return Ok(s.into());
        }
        vm.reserve(s.len() * 24)?;
        Ok(super::intl::normalize(&s.to_string(), f.ends_with('D')).into())
    });
    vm.def(p, "isWellFormed", 0, |vm, t, _| Ok((char::decode_utf16(this_str(vm, t)?.units()).all(|c| c.is_ok())).into()));
    vm.def(p, "toWellFormed", 0, |vm, t, _| Ok(this_str(vm, t)?.to_string().into()));
    vm.def(p, "split", 2, |vm, t, a| vm.split(t, a));
    vm.def(p, "replace", 2, |vm, t, a| vm.replace(t, a, false));
    vm.def(p, "replaceAll", 2, |vm, t, a| vm.replace(t, a, true));
    fn to_re(vm: &mut Vm, v: &Value, flags: &str) -> R<Obj> {
        if let Some(o) = is_regexp(v) {
            return Ok(o);
        }
        let s = if v.is_undef() { JsStr::ascii(b"(?:)") } else { vm.to_str(v)? };
        Ok(vm.regexp(&s, &JsStr::new(flags))?.obj().unwrap())
    }
    vm.def(p, "match", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let re = to_re(vm, &arg(a, 0), "")?;
        let Kind::RegExp(r) = &re.kind else { unreachable!() };
        if !r.flags.contains('g') {
            return vm.exec_result(re, &s);
        }
        let m = vm.all_matches(re, &s)?;
        if m.is_empty() {
            return Ok(Value::Null);
        }
        let v = m.iter().map(|c| c[0].map_or(U, |(a, b)| Value::Str(s.slice(a, b)))).collect();
        Ok(vm.array(v))
    });
    vm.def(p, "matchAll", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let re = to_re(vm, &arg(a, 0), "g")?;
        let Kind::RegExp(r) = &re.kind else { unreachable!() };
        if !r.flags.contains('g') {
            return Err(vm.type_error("String.prototype.matchAll called with a non-global RegExp argument"));
        }
        let m = vm.all_matches(re, &s)?;
        let v = m.iter().map(|c| vm.match_array(re, &s, c)).collect();
        let v = vm.array(v);
        Ok(make_iter(vm, v, IterKind::Values))
    });
    vm.def(p, "search", 1, |vm, t, a| {
        let s = this_str(vm, t)?;
        let re = to_re(vm, &arg(a, 0), "")?;
        let Kind::RegExp(r) = &re.kind else { unreachable!() };
        Ok(Value::Num(r.prog.exec(&s, 0, false).map_or(-1.0, |c| c[0].unwrap().0 as f64)))
    });
    vm.def_sym(p, Key::sym_iterator, "[Symbol.iterator]", 0, |vm, t, _| {
        let s = this_str(vm, t)?;
        Ok(make_iter(vm, s.into(), IterKind::Values))
    });
}

fn regex(vm: &mut Vm) {
    let p = vm.p.regexp;
    let c = vm.ctor("RegExp", 2, p, |vm, _, a| {
        let (x, f) = (arg(a, 0), arg(a, 1));
        let (s, old) = match is_regexp(&x).map(|o| &o.data().kind) {
            Some(Kind::RegExp(r)) => {
                if vm.new_target.is_undef() && f.is_undef() {
                    return Ok(x);
                }
                (r.source.clone(), r.flags.clone())
            }
            _ if x.is_undef() => (JsStr::ascii(b""), String::new()),
            _ => (vm.to_str(&x)?, String::new()),
        };
        let f = if f.is_undef() { JsStr::new(&old) } else { vm.to_str(&f)? };
        vm.regexp(&s, &f)
    });
    vm.accessor(c, Key::sym_species, Some(|_, t, _| Ok(t.clone())), None, C);
    vm.def(c, "escape", 1, |vm, _, a| {
        let s = vm.to_string(&arg(a, 0))?;
        let mut o = String::new();
        for (i, c) in s.chars().enumerate() {
            if "^$\\.*+?()[]{}|/".contains(c) {
                o.push('\\');
                o.push(c);
            } else if (i == 0 && c.is_ascii_alphanumeric()) || (c.is_ascii() && !c.is_ascii_alphanumeric() && c != '_') {
                o += &format!("\\x{:02x}", c as u32);
            } else {
                o.push(c);
            }
        }
        Ok(o.into())
    });
    fn escaped(r: &RegExp) -> String {
        if r.source.len() == 0 {
            return "(?:)".into();
        }
        let (mut o, mut class, mut esc) = (String::new(), false, false);
        for c in r.source.to_string().chars() {
            match c {
                '\n' => {
                    o += "\\n";
                    continue;
                }
                '/' if !class && !esc => o.push('\\'),
                '[' if !esc => class = true,
                ']' if !esc => class = false,
                _ => {}
            }
            esc = c == '\\' && !esc;
            o.push(c);
        }
        o
    }
    vm.getter(p, "source", |vm, t, _| match is_regexp(t).map(|o| &o.data().kind) {
        Some(Kind::RegExp(r)) => Ok(escaped(r).into()),
        _ if t.obj() == Some(vm.p.regexp) => Ok("(?:)".into()),
        _ => Err(vm.type_error("RegExp.prototype.source getter called on non-RegExp object")),
    });
    macro_rules! flags {
        ($($n:literal $c:literal)*) => { $(vm.getter(p, $n, |_, t, _| Ok(match is_regexp(t).map(|o| &o.data().kind) {
            Some(Kind::RegExp(r)) => r.flags.contains($c).into(),
            _ => U,
        }));)* };
    }
    flags! { "hasIndices" 'd' "global" 'g' "ignoreCase" 'i' "multiline" 'm' "dotAll" 's' "unicode" 'u' "unicodeSets" 'v' "sticky" 'y' }
    vm.getter(p, "flags", |vm, t, _| {
        let Some(o) = t.obj() else { return Err(vm.type_error("RegExp.prototype.flags getter called on non-object")) };
        let mut s = String::new();
        for (n, c) in [("hasIndices", 'd'), ("global", 'g'), ("ignoreCase", 'i'), ("multiline", 'm'), ("dotAll", 's'), ("unicode", 'u'), ("unicodeSets", 'v'), ("sticky", 'y')] {
            if vm.get_s(o, n)?.truthy() {
                s.push(c);
            }
        }
        Ok(s.into())
    });
    vm.def(p, "exec", 1, |vm, t, a| {
        let Some(o) = is_regexp(t) else { return Err(vm.type_error("Receiver is not a RegExp")) };
        let s = vm.to_str(&arg(a, 0))?;
        Ok(match vm.re_exec(o, &s)? {
            Some(c) => vm.match_array(o, &s, &c),
            None => Value::Null,
        })
    });
    vm.def(p, "test", 1, |vm, t, a| {
        let s = vm.to_str(&arg(a, 0))?;
        match is_regexp(t) {
            Some(o) if vm.get(o, Key::exec)?.obj().is_some_and(|f| matches!(f.kind, Kind::Native { .. })) => Ok(vm.re_exec(o, &s)?.is_some().into()),
            _ => {
                let Some(o) = t.obj() else { return Err(vm.type_error("Receiver is not a RegExp")) };
                Ok((!vm.exec_result(o, &s)?.is_nullish()).into())
            }
        }
    });
    vm.def(p, "toString", 0, |vm, t, _| {
        let Some(o) = t.obj() else { return Err(vm.type_error("Receiver is not an object")) };
        let (s, f) = (vm.get(o, Key::source)?, vm.get(o, Key::flags)?);
        Ok(format!("/{}/{}", vm.to_string(&s)?, vm.to_string(&f)?).into())
    });
    vm.def(p, "compile", 2, |_, t, _| Ok(t.clone()));
    // The protocol methods delegate to the string implementations.
    let sp = vm.p.string;
    for (sym, name) in [("match", "match"), ("matchAll", "matchAll"), ("replace", "replace"), ("search", "search"), ("split", "split")] {
        let k = Key::well_known().find(|k| k.0 == sym).unwrap().1;
        let Some(Prop { slot: Slot::V(f), .. }) = sp.props.get(Key::new(name)).cloned() else { unreachable!() };
        let d = vm.native_with(2, vec![f], |vm, t, a| {
            let f = vm.data_of(0);
            let mut v = vec![t.clone()];
            v.extend_from_slice(a.get(1..).unwrap_or(&[]));
            vm.call(&f, &arg(a, 0), &v)
        });
        p.m().props.set(k, Prop::data(d, WC));
    }
}

// ───────────────────────── JSON ─────────────────────────

struct JsonParser<'a> {
    b: View<'a>,
    s: &'a JsStr,
    i: usize,
    /// Values read.
    n: usize,
}
impl JsonParser<'_> {
    fn peek(&self) -> u16 {
        if self.i < self.b.len() { self.b.at(self.i) } else { 0 }
    }
    fn ws(&mut self) {
        while matches!(self.peek(), 32 | 9 | 10 | 13) {
            self.i += 1;
        }
    }
    fn fail<T>(&self, vm: &mut Vm) -> R<T> {
        let m = if self.i >= self.b.len() { "Unexpected end of JSON input".to_string() } else { format!("Unexpected token '{}' in JSON at position {}", char::from_u32(self.b.at(self.i) as u32).unwrap_or('?'), self.i) };
        Err(vm.error(vm.p.syntax_error, &m))
    }
    fn lit(&mut self, vm: &mut Vm, t: &str, v: Value) -> R {
        for c in t.bytes() {
            if self.peek() != c as u16 {
                return self.fail(vm);
            }
            self.i += 1;
        }
        Ok(v)
    }
    fn string(&mut self, vm: &mut Vm) -> R<JsStr> {
        self.i += 1;
        let st = self.i;
        while !matches!(self.peek(), 0..=31 | 34 | 92) {
            self.i += 1;
        }
        if self.peek() == 34 {
            self.i += 1;
            return Ok(self.s.slice(st, self.i - 1));
        }
        let mut o: Vec<u16> = (st..self.i).map(|i| self.b.at(i)).collect();
        loop {
            let c = self.peek();
            match c {
                34 => {
                    self.i += 1;
                    return Ok(JsStr::utf16(&o));
                }
                92 => {
                    self.i += 1;
                    let e = self.peek();
                    self.i += 1;
                    o.push(match e as u8 {
                        b'n' => 10,
                        b't' => 9,
                        b'r' => 13,
                        b'b' => 8,
                        b'f' => 12,
                        b'"' | b'\\' | b'/' if e < 128 => e,
                        b'u' => {
                            let mut v = 0;
                            for _ in 0..4 {
                                let Some(d) = char::from_u32(self.peek() as u32).and_then(|c| c.to_digit(16)) else { return self.fail(vm) };
                                v = v * 16 + d as u16;
                                self.i += 1;
                            }
                            v
                        }
                        _ => {
                            self.i -= 1;
                            return self.fail(vm);
                        }
                    });
                }
                0..=31 => return self.fail(vm),
                _ => {
                    o.push(c);
                    self.i += 1;
                }
            }
        }
    }
    /// One digit or more.
    fn digits(&mut self, vm: &mut Vm) -> R<()> {
        if !matches!(self.peek(), 48..=57) {
            return self.fail(vm);
        }
        while matches!(self.peek(), 48..=57) {
            self.i += 1;
        }
        Ok(())
    }
    fn value(&mut self, vm: &mut Vm) -> R {
        vm.check_stack()?;
        self.n += 1;
        if self.n & 0xffff == 0 {
            vm.reserve(0)?;
        }
        self.ws();
        let c = self.peek();
        match c as u8 as char {
            _ if c > 127 => self.fail(vm),
            '"' => Ok(Value::Str(self.string(vm)?)),
            '{' => {
                self.i += 1;
                let o = vm.object();
                self.ws();
                if self.peek() == b'}' as u16 {
                    self.i += 1;
                    return Ok(o.into());
                }
                loop {
                    self.ws();
                    if self.peek() != 34 {
                        return self.fail(vm);
                    }
                    let k = Key::from_js(&self.string(vm)?);
                    self.ws();
                    if self.peek() != b':' as u16 {
                        return self.fail(vm);
                    }
                    self.i += 1;
                    let v = self.value(vm)?;
                    o.m().props.set(k, Prop::data(v, WEC));
                    self.ws();
                    let c = self.peek();
                    if c != b',' as u16 && c != b'}' as u16 {
                        return self.fail(vm);
                    }
                    self.i += 1;
                    if c == b'}' as u16 {
                        return Ok(o.into());
                    }
                }
            }
            '[' => {
                self.i += 1;
                let mut v = vec![];
                self.ws();
                if self.peek() == b']' as u16 {
                    self.i += 1;
                    return Ok(vm.array(v));
                }
                loop {
                    v.push(self.value(vm)?);
                    self.ws();
                    let c = self.peek();
                    if c != b',' as u16 && c != b']' as u16 {
                        return self.fail(vm);
                    }
                    self.i += 1;
                    if c == b']' as u16 {
                        return Ok(vm.array(v));
                    }
                }
            }
            't' => self.lit(vm, "true", true.into()),
            'f' => self.lit(vm, "false", false.into()),
            'n' => self.lit(vm, "null", Value::Null),
            '-' | '0'..='9' => {
                let st = self.i;
                self.i += (c == b'-' as u16) as usize;
                if self.peek() == b'0' as u16 {
                    self.i += 1;
                } else {
                    self.digits(vm)?;
                }
                if self.peek() == b'.' as u16 {
                    self.i += 1;
                    self.digits(vm)?;
                }
                if matches!(self.peek(), 69 | 101) {
                    self.i += 1;
                    self.i += matches!(self.peek(), 43 | 45) as usize;
                    self.digits(vm)?;
                }
                let t = self.s.slice(st, self.i);
                match t.as_ascii().and_then(|t| t.parse::<f64>().ok()) {
                    Some(n) => Ok(Value::Num(n)),
                    None => self.fail(vm),
                }
            }
            _ => self.fail(vm),
        }
    }
}
fn revive(vm: &mut Vm, holder: Obj, k: Key, f: &Value) -> R {
    vm.check_stack()?;
    let v = vm.get(holder, k)?;
    if let Some(o) = v.obj() {
        for k in vm.enum_keys(o)? {
            let x = revive(vm, o, k, f)?;
            if x.is_undef() {
                vm.delete(o, k)?;
            } else {
                vm.define_own(o, k, Prop::data(x, WEC))?;
            }
        }
    }
    vm.call(f, &holder.into(), &[Value::Str(k.to_js()), v])
}
pub fn quote(s: &JsStr, out: &mut Vec<u16>) {
    out.push(34);
    let v = s.view();
    for i in 0..v.len() {
        let c = v.at(i);
        let esc = match c {
            34 | 92 => c as u8,
            8 => b'b',
            9 => b't',
            10 => b'n',
            12 => b'f',
            13 => b'r',
            0xd800..=0xdfff => {
                let pair = if c < 0xdc00 { i + 1 < v.len() && (0xdc00..0xe000).contains(&v.at(i + 1)) } else { i > 0 && (0xd800..0xdc00).contains(&v.at(i - 1)) };
                if pair { 0 } else { b'u' }
            }
            0..=31 => b'u',
            _ => 0,
        };
        match esc {
            0 => out.push(c),
            b'u' => out.extend(format!("\\u{c:04x}").encode_utf16()),
            e => out.extend([92, e as u16]),
        }
    }
    out.push(34);
}
struct Stringify {
    f: Value,
    allow: Option<Vec<Key>>,
    gap: Vec<u16>,
    indent: Vec<u16>,
    stack: Vec<Obj>,
    out: Vec<u16>,
    /// Size of `out` when the memory for it was last looked at.
    held: usize,
}
impl Stringify {
    /// Appends the value; false when it is omitted.
    fn value(&mut self, vm: &mut Vm, holder: Option<Obj>, k: Key, mut v: Value) -> R<bool> {
        vm.check_stack()?;
        if self.out.len() > 1 << 29 {
            return Err(vm.range_error("Invalid string length"));
        }
        if self.out.capacity() > self.held {
            // A buffer that grows is copied to one twice as large.
            self.held = self.out.capacity();
            vm.reserve(self.held * 4)?;
        }
        if v.obj().is_some() || matches!(v, Value::Big(_)) {
            let f = vm.get_v(&v, Key::to_json)?;
            if f.callable() {
                v = vm.call(&f, &v, &[Value::Str(k.to_js())])?;
            }
        }
        if !self.f.is_undef() {
            let h = match holder {
                Some(h) => h,
                None => {
                    let h = vm.object();
                    h.m().props.set(Key::empty, Prop::data(v.clone(), WEC));
                    h
                }
            };
            let f = self.f.clone();
            v = vm.call(&f, &h.into(), &[Value::Str(k.to_js()), v])?;
        }
        if let Some(Kind::Primitive(p)) = v.obj().map(|o| &o.data().kind) {
            v = match p {
                Value::Num(_) => Value::Num(vm.to_number(&v)?),
                Value::Str(_) => Value::Str(vm.to_str(&v)?),
                p => p.clone(),
            };
        }
        let lit = |s: &str, out: &mut Vec<u16>| out.extend(s.bytes().map(|b| b as u16));
        match &v {
            Value::Null => lit("null", &mut self.out),
            Value::Bool(b) => lit(if *b { "true" } else { "false" }, &mut self.out),
            Value::Num(n) => lit(&if n.is_finite() { num::to_string(*n) } else { "null".into() }, &mut self.out),
            Value::Str(s) => {
                if s.len() > 1 << 16 {
                    let long = (0..s.len()).filter(|&i| s.view().at(i) < 32).count();
                    vm.reserve((s.len() + long * 5) * 2 + self.out.capacity() * 2)?;
                }
                quote(s, &mut self.out)
            }
            Value::Big(_) => return Err(vm.type_error("Do not know how to serialize a BigInt")),
            Value::Obj(o) if !o.callable() => {
                let o = *o;
                if self.stack.contains(&o) {
                    return Err(vm.type_error("Converting circular structure to JSON"));
                }
                self.stack.push(o);
                let depth = self.indent.len();
                self.indent.extend_from_slice(&self.gap.clone());
                let is_arr = o.array().is_some() || matches!(&o.kind, Kind::Proxy(Some((t, _))) if t.array().is_some());
                let mut first = true;
                self.out.push(if is_arr { b'[' } else { b'{' } as u16);
                let keys = if is_arr {
                    (0..vm.length_of(o)? as u32).map(Key::index).collect()
                } else if let Some(a) = &self.allow {
                    a.clone()
                } else {
                    vm.enum_keys(o)?
                };
                for k in keys {
                    let mark = self.out.len();
                    if !first {
                        self.out.push(b',' as u16);
                    }
                    if !self.gap.is_empty() {
                        self.out.push(10);
                        self.out.extend_from_slice(&self.indent);
                    }
                    if !is_arr {
                        quote(&k.to_js(), &mut self.out);
                        self.out.push(b':' as u16);
                        if !self.gap.is_empty() {
                            self.out.push(32);
                        }
                    }
                    let v = vm.get(o, k)?;
                    if self.value(vm, Some(o), k, v)? {
                        first = false;
                    } else if is_arr {
                        lit("null", &mut self.out);
                        first = false;
                    } else {
                        self.out.truncate(mark);
                    }
                }
                self.indent.truncate(depth);
                if !first && !self.gap.is_empty() {
                    self.out.push(10);
                    self.out.extend_from_slice(&self.indent);
                }
                self.out.push(if is_arr { b']' } else { b'}' } as u16);
                self.stack.pop();
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
impl Vm {
    pub fn json_parse(&mut self, s: &JsStr) -> R {
        let mut p = JsonParser { b: s.view(), s, i: 0, n: 0 };
        let v = p.value(self)?;
        p.ws();
        if p.i < p.b.len() {
            return p.fail(self);
        }
        Ok(v)
    }
    pub fn json_stringify(&mut self, v: &Value, f: &Value, space: &Value) -> R {
        let mut allow = None;
        if let Some(l) = f.obj().filter(|o| o.array().is_some()) {
            let mut keys = vec![];
            for v in l.array().unwrap().clone() {
                let k = self.to_key(&v)?;
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
            allow = Some(keys);
        }
        let gap = match space {
            Value::Num(n) => vec![32; n.clamp(0.0, 10.0) as usize],
            Value::Str(s) => s.slice(0, s.len().min(10)).units(),
            _ => vec![],
        };
        let mut st = Stringify { f: if f.callable() { f.clone() } else { U }, allow, gap, indent: vec![], stack: vec![], out: vec![], held: 1 << 16 };
        Ok(if st.value(self, None, Key::empty, v.clone())? { JsStr::utf16(&st.out).into() } else { U })
    }
}
fn json(vm: &mut Vm) {
    let j = vm.object();
    let g = vm.global;
    g.m().props.set(Key::new("JSON"), Prop::data(j.into(), WC));
    vm.tag(j, "JSON");
    vm.def(j, "parse", 2, |vm, _, a| {
        let s = vm.to_str(&arg(a, 0))?;
        let v = vm.json_parse(&s)?;
        if arg(a, 1).callable() {
            let h = vm.object();
            h.m().props.set(Key::empty, Prop::data(v, WEC));
            return revive(vm, h, Key::empty, &a[1]);
        }
        Ok(v)
    });
    vm.def(j, "stringify", 3, |vm, _, a| vm.json_stringify(&arg(a, 0), &arg(a, 1), &arg(a, 2)));
}

fn uri(vm: &mut Vm) {
    const MARKS: &str = "-_.!~*'()";
    fn encode(vm: &mut Vm, a: &[Value], keep: &str) -> R {
        let s = vm.to_str(&arg(a, 0))?;
        vm.reserve(s.len() * 20)?;
        let Ok(s) = String::from_utf16(&s.units()) else { return Err(vm.error(vm.p.uri_error, "URI malformed")) };
        let mut o = String::with_capacity(s.len());
        for b in s.bytes() {
            if b.is_ascii_alphanumeric() || keep.as_bytes().contains(&b) { o.push(b as char) } else { o += &format!("%{b:02X}") }
        }
        Ok(o.into())
    }
    fn decode(vm: &mut Vm, a: &[Value], keep: &str) -> R {
        let s = vm.to_string(&arg(a, 0))?;
        let b = s.as_bytes();
        let hex = |i: usize| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok());
        let mut o = String::with_capacity(s.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] != b'%' {
                let c = s[i..].chars().next().unwrap();
                o.push(c);
                i += c.len_utf8();
                continue;
            }
            let n = match hex(i) {
                Some(h) if h < 0x80 => 1,
                Some(h) if h >= 0xc2 => h.leading_ones() as usize,
                _ => 0,
            };
            let bytes: Option<Vec<u8>> = (0..n).map(|k| if b.get(i + k * 3) == Some(&b'%') { hex(i + k * 3) } else { None }).collect();
            match bytes.filter(|v| !v.is_empty()).and_then(|v| String::from_utf8(v).ok()) {
                Some(c) if keep.contains(&c) => o += &s[i..i + 3],
                Some(c) => o += &c,
                None => return Err(vm.error(vm.p.uri_error, "URI malformed")),
            }
            i += n * 3;
        }
        Ok(o.into())
    }
    let g = vm.global;
    vm.def(g, "encodeURIComponent", 1, |vm, _, a| encode(vm, a, MARKS));
    vm.def(g, "encodeURI", 1, |vm, _, a| encode(vm, a, "-_.!~*'();/?:@&=+$,#"));
    vm.def(g, "decodeURIComponent", 1, |vm, _, a| decode(vm, a, ""));
    vm.def(g, "decodeURI", 1, |vm, _, a| decode(vm, a, ";/?:@&=+$,#"));
    vm.def(g, "escape", 1, |vm, _, a| {
        let mut o = String::new();
        let s = vm.to_str(&arg(a, 0))?;
        vm.reserve(s.len() * 16)?;
        for c in s.units() {
            match c {
                c if c < 128 && ((c as u8).is_ascii_alphanumeric() || b"@*_+-./".contains(&(c as u8))) => o.push(c as u8 as char),
                c if c < 256 => o += &format!("%{c:02X}"),
                c => o += &format!("%u{c:04X}"),
            }
        }
        Ok(o.into())
    });
    vm.def(g, "unescape", 1, |vm, _, a| {
        let u = vm.to_str(&arg(a, 0))?.units();
        let hex = |r: std::ops::Range<usize>| u.get(r)?.iter().try_fold(0u16, |a, c| Some(a * 16 + char::from_u32(*c as u32)?.to_digit(16)? as u16));
        let (mut o, mut i) = (vec![], 0);
        while i < u.len() {
            if u[i] == b'%' as u16 {
                if let (Some(v), true) = (hex(i + 2..i + 6), u.get(i + 1) == Some(&(b'u' as u16))) {
                    o.push(v);
                    i += 6;
                    continue;
                }
                if let Some(v) = hex(i + 1..i + 3) {
                    o.push(v);
                    i += 3;
                    continue;
                }
            }
            o.push(u[i]);
            i += 1;
        }
        Ok(JsStr::utf16(&o).into())
    });
}
