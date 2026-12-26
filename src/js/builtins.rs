//! Standard library, part one: objects, functions, arrays, numbers, symbols, errors.

use super::big::Big;
use super::num;
use super::value::*;
use super::vm::{Mode, Vm, R};

pub fn arg(a: &[Value], i: usize) -> Value {
    a.get(i).cloned().unwrap_or_default()
}
const U: Value = Value::Undefined;

/// Installation helpers, also used by the DOM bindings.
impl Vm {
    pub fn def(&mut self, o: Obj, name: &str, len: u8, f: Native) -> Obj {
        let n = self.native(name, len, f);
        o.m().props.set(Key::new(name), Prop::data(n.into(), WC));
        n
    }
    pub fn def_sym(&mut self, o: Obj, k: Key, name: &str, len: u8, f: Native) -> Obj {
        let n = self.native(name, len, f);
        o.m().props.set(k, Prop::data(n.into(), WC));
        n
    }
    pub fn getter(&mut self, o: Obj, name: &str, g: Native) {
        self.accessor(o, Key::new(name), Some(g), None, C);
    }
    pub fn accessor(&mut self, o: Obj, k: Key, g: Option<Native>, s: Option<Native>, flags: u8) {
        let mut mk = |p: &str, f: Option<Native>| f.map_or(U, |f| self.native(&format!("{p} {k}"), (p == "set") as u8, f).into());
        let pair = (mk("get", g), mk("set", s));
        o.m().props.set(k, Prop::accessor(pair.0, pair.1, flags));
    }
    /// Global constructor `name` with the given prototype object.
    pub fn ctor(&mut self, name: &str, len: u8, proto: Obj, f: Native) -> Obj {
        let c = self.native(name, len, f);
        if let Kind::Native { ctor, .. } = &mut c.m().kind {
            *ctor = true;
        }
        c.m().props.set(Key::prototype, Prop::data(proto.into(), 0));
        proto.m().props.set(Key::constructor, Prop::data(c.into(), WC));
        let g = self.global;
        g.m().props.set(Key::new(name), Prop::data(c.into(), WC));
        c
    }
    pub fn tag(&mut self, o: Obj, name: &str) {
        o.m().props.set(Key::sym_to_string_tag, Prop::data(Value::str(name), C));
    }
    pub fn constant(&mut self, o: Obj, name: &str, v: impl Into<Value>) {
        o.m().props.set(Key::new(name), Prop::data(v.into(), 0));
    }
    /// Object with the given properties.
    pub fn record(&mut self, items: &[(&str, Value)]) -> Value {
        let o = self.object();
        for (k, v) in items {
            o.m().props.set(Key::new(k), Prop::data(v.clone(), WEC));
        }
        o.into()
    }
    pub fn need_new(&mut self, name: &str) -> R<()> {
        if self.new_target.is_undef() { Err(self.type_error(format!("Constructor {name} requires 'new'"))) } else { Ok(()) }
    }
}

pub fn install(vm: &mut Vm) {
    let g = vm.global;
    let obj = vm.p.object;
    g.m().props.set(Key::global_this, Prop::data(Value::Obj(g), WC));
    macro_rules! protos { ($($n:ident)*) => { $(vm.p.$n = vm.object();)* }; }
    // Functions come first: every native needs their prototype.
    vm.p.function = vm.heap.alloc(Some(obj), Kind::Native { f: |_, _, _| Ok(U), name: Key::empty, len: 0, ctor: false, data: vec![] });
    vm.p.array = vm.heap.alloc(Some(obj), Kind::Array(vec![]));
    vm.p.string = vm.heap.alloc(Some(obj), Kind::Primitive(Value::str("")));
    vm.p.number = vm.heap.alloc(Some(obj), Kind::Primitive(Value::Num(0.0)));
    vm.p.boolean = vm.heap.alloc(Some(obj), Kind::Primitive(Value::Bool(false)));
    protos! { symbol bigint error iterator async_iterator promise regexp date map set weakmap weakset weakref buffer typed_base dataview }
    let it = vm.p.iterator;
    vm.p.builtin_iter = vm.heap.alloc(Some(it), Kind::Ordinary);
    vm.p.generator = vm.heap.alloc(Some(it), Kind::Ordinary);
    let ait = vm.p.async_iterator;
    vm.p.async_generator = vm.heap.alloc(Some(ait), Kind::Ordinary);

    object(vm);
    function(vm);
    errors(vm);
    iterators(vm);
    array(vm);
    primitives(vm);
    math(vm);
    super::text::install(vm);
    super::collections::install(vm);
    super::date::install(vm);
    super::intl::install(vm);

    vm.constant(g, "NaN", f64::NAN);
    vm.constant(g, "Infinity", f64::INFINITY);
    vm.constant(g, "undefined", U);
    vm.def(g, "parseInt", 2, |vm, _, a| {
        let s = vm.to_string(&arg(a, 0))?;
        let mut r = vm.to_int32(&arg(a, 1))?;
        let t = s.trim_start_matches(|c: char| (c as u32) < 0x10000 && num::is_space(c as u16));
        let (neg, mut t) = match t.strip_prefix('-') {
            Some(t) => (true, t),
            None => (false, t.strip_prefix('+').unwrap_or(t)),
        };
        if r == 0 || r == 16 {
            if let Some(h) = t.strip_prefix("0x").or(t.strip_prefix("0X")) {
                t = h;
                r = 16;
            }
        }
        if r == 0 {
            r = 10;
        }
        if !(2..=36).contains(&r) {
            return Ok(Value::Num(f64::NAN));
        }
        let end = t.find(|c: char| !c.is_digit(r as u32)).unwrap_or(t.len());
        let d = &t[..end];
        let v = if d.is_empty() {
            f64::NAN
        } else if r == 10 {
            d.parse().unwrap_or(f64::NAN)
        } else {
            d.chars().fold(0.0, |a, c| a * r as f64 + c.to_digit(r as u32).unwrap() as f64)
        };
        Ok(Value::Num(if neg { -v } else { v }))
    });
    vm.def(g, "parseFloat", 1, |vm, _, a| {
        let v = arg(a, 0);
        if let Value::Num(n) = v {
            return Ok(Value::Num(n + 0.0));
        }
        let s = vm.to_string(&v)?;
        Ok(Value::Num(num::parse_prefix(s.trim_start_matches(|c: char| (c as u32) < 0x10000 && num::is_space(c as u16))).0))
    });
    vm.def(g, "isNaN", 1, |vm, _, a| Ok(vm.to_number(&arg(a, 0))?.is_nan().into()));
    vm.def(g, "isFinite", 1, |vm, _, a| Ok(vm.to_number(&arg(a, 0))?.is_finite().into()));
    vm.def(g, "eval", 1, |vm, _, a| match &arg(a, 0) {
        // Always indirect: code runs in the global scope.
        Value::Str(s) => vm.run_script(&s.to_string(), "eval", 0),
        v => Ok(v.clone()),
    });
    vm.run_script(include_str!("prelude.js"), "native", 0).unwrap_or_else(|e| panic!("prelude: {}", vm.brief(&e)));
}

// ───────────────────────── Object ─────────────────────────

fn key_array(vm: &mut Vm, k: Vec<Key>) -> Value {
    let v = k.into_iter().map(Key::to_value).collect();
    vm.array(v)
}
fn define(vm: &mut Vm, o: Obj, k: Key, d: &Value) -> R<bool> {
    let Some(d) = d.obj() else { return Err(vm.type_error(format!("Property description must be an object: {}", vm.brief(d)))) };
    let old = vm.get_own(o, k)?;
    let p = vm.to_prop(d, old)?;
    vm.define_own(o, k, p)
}
fn define_all(vm: &mut Vm, o: Obj, props: &Value) -> R<()> {
    let p = vm.to_object(props)?;
    for k in vm.own_keys(p)? {
        if vm.get_own(p, k)?.is_some_and(|x| x.enumerable()) {
            let d = vm.get(p, k)?;
            if !define(vm, o, k, &d)? {
                return Err(vm.type_error(format!("Cannot redefine property: {k}")));
            }
        }
    }
    Ok(())
}
fn freeze(vm: &mut Vm, v: &Value, frozen: bool) -> R {
    if let Some(o) = v.obj() {
        if let Kind::Proxy(Some((t, _))) = o.kind {
            vm.check_stack()?;
            freeze(vm, &t.into(), frozen)?;
            return Ok(v.clone());
        }
        vm.materialize(o);
        let m = o.m();
        m.flags |= NOT_EXTENSIBLE | if frozen { FROZEN } else { 0 };
        for (k, p) in m.props.iter_mut() {
            if super::vm::is_private(k) {
                continue;
            }
            p.flags &= if frozen && matches!(p.slot, Slot::V(_)) { E } else { W | E };
        }
    }
    Ok(v.clone())
}

fn object(vm: &mut Vm) {
    let p = vm.p.object;
    let c = vm.ctor("Object", 1, p, |vm, _, a| {
        if let (Value::Obj(nt), c) = (vm.new_target.clone(), vm.callee) {
            if nt != c {
                let p = vm.proto_for(vm.p.object)?;
                return Ok(vm.heap.alloc(Some(p), Kind::Ordinary).into());
            }
        }
        let v = arg(a, 0);
        if v.is_nullish() { Ok(vm.object().into()) } else { Ok(vm.to_object(&v)?.into()) }
    });
    vm.def(c, "keys", 1, |vm, _, a| {
        let o = vm.to_object(&arg(a, 0))?;
        let k = vm.enum_keys(o)?;
        vm.reserve(k.len() * 90)?;
        Ok(key_array(vm, k))
    });
    vm.def(c, "values", 1, |vm, _, a| {
        let o = vm.to_object(&arg(a, 0))?;
        let v = vm.enum_keys(o)?.into_iter().map(|k| vm.get(o, k)).collect::<R<Vec<_>>>()?;
        Ok(vm.array(v))
    });
    vm.def(c, "entries", 1, |vm, _, a| {
        let o = vm.to_object(&arg(a, 0))?;
        let mut out = vec![];
        let k = vm.enum_keys(o)?;
        vm.reserve(k.len() * 300)?;
        for k in k {
            let v = vm.get(o, k)?;
            out.push(vm.array(vec![k.to_value(), v]));
        }
        Ok(vm.array(out))
    });
    vm.def(c, "fromEntries", 1, |vm, _, a| {
        let o = vm.object();
        for e in vm.iterate(&arg(a, 0))? {
            let k = vm.get_index(&e, &Value::Num(0.0))?;
            let k = vm.to_key(&k)?;
            let v = vm.get_index(&e, &Value::Num(1.0))?;
            o.m().props.set(k, Prop::data(v, WEC));
        }
        Ok(o.into())
    });
    vm.def(c, "assign", 2, |vm, _, a| {
        let t = vm.to_object(&arg(a, 0))?;
        for s in a.iter().skip(1).filter(|s| !s.is_nullish()) {
            let s = vm.to_object(s)?;
            for k in vm.own_keys(s)? {
                if vm.get_own(s, k)?.is_some_and(|p| p.enumerable()) {
                    let v = vm.get(s, k)?;
                    vm.set(t, k, v)?;
                }
            }
        }
        Ok(t.into())
    });
    vm.def(c, "create", 2, |vm, _, a| {
        let p = match &arg(a, 0) {
            Value::Obj(p) => Some(*p),
            Value::Null => None,
            v => return Err(vm.type_error(format!("Object prototype may only be an Object or null: {}", vm.brief(v)))),
        };
        let o = vm.heap.alloc(p, Kind::Ordinary);
        if !arg(a, 1).is_undef() {
            define_all(vm, o, &a[1])?;
        }
        Ok(o.into())
    });
    vm.def(c, "defineProperty", 3, |vm, _, a| {
        let Some(o) = arg(a, 0).obj() else { return Err(vm.type_error("Object.defineProperty called on non-object")) };
        let k = vm.to_key(&arg(a, 1))?;
        if !define(vm, o, k, &arg(a, 2))? {
            return Err(vm.type_error(format!("Cannot redefine property: {k}")));
        }
        Ok(o.into())
    });
    vm.def(c, "defineProperties", 2, |vm, _, a| {
        let Some(o) = arg(a, 0).obj() else { return Err(vm.type_error("Object.defineProperties called on non-object")) };
        define_all(vm, o, &arg(a, 1))?;
        Ok(o.into())
    });
    vm.def(c, "getOwnPropertyDescriptor", 2, |vm, _, a| {
        let o = vm.to_object(&arg(a, 0))?;
        let k = vm.to_key(&arg(a, 1))?;
        Ok(match vm.get_own(o, k)? {
            Some(p) => vm.from_prop(&p),
            None => U,
        })
    });
    vm.def(c, "getOwnPropertyDescriptors", 1, |vm, _, a| {
        let o = vm.to_object(&arg(a, 0))?;
        let r = vm.object();
        let k = vm.own_keys(o)?;
        vm.reserve(k.len() * 500)?;
        for k in k {
            if let Some(p) = vm.get_own(o, k)? {
                let d = vm.from_prop(&p);
                r.m().props.set(k, Prop::data(d, WEC));
            }
        }
        Ok(r.into())
    });
    vm.def(c, "getOwnPropertyNames", 1, |vm, _, a| {
        let o = vm.to_object(&arg(a, 0))?;
        let k = vm.own_keys(o)?.into_iter().filter(|k| !k.is_symbol()).collect();
        Ok(key_array(vm, k))
    });
    vm.def(c, "getOwnPropertySymbols", 1, |vm, _, a| {
        let o = vm.to_object(&arg(a, 0))?;
        let k = vm.own_keys(o)?.into_iter().filter(|k| k.is_symbol()).collect();
        Ok(key_array(vm, k))
    });
    vm.def(c, "getPrototypeOf", 1, |vm, _, a| {
        let o = vm.to_object(&arg(a, 0))?;
        Ok(vm.get_proto(o)?.into())
    });
    vm.def(c, "setPrototypeOf", 2, |vm, _, a| {
        if let Some(o) = arg(a, 0).obj() {
            let p = match &arg(a, 1) {
                Value::Null => None,
                Value::Obj(p) => Some(*p),
                v => return Err(vm.type_error(format!("Object prototype may only be an Object or null: {}", vm.brief(v)))),
            };
            if !vm.set_proto(o, p)? {
                return Err(vm.type_error("#<Object> is not extensible"));
            }
        }
        Ok(arg(a, 0))
    });
    vm.def(c, "is", 2, |_, _, a| Ok(arg(a, 0).same_value(&arg(a, 1)).into()));
    vm.def(c, "freeze", 1, |vm, _, a| freeze(vm, &arg(a, 0), true));
    vm.def(c, "seal", 1, |vm, _, a| freeze(vm, &arg(a, 0), false));
    vm.def(c, "preventExtensions", 1, |_, _, a| {
        if let Some(o) = arg(a, 0).obj() {
            o.m().flags |= NOT_EXTENSIBLE;
        }
        Ok(arg(a, 0))
    });
    fn locked(o: Obj, frozen: bool) -> bool {
        let elems = o.array().is_none_or(|a| a.is_empty());
        o.flags & FROZEN != 0 || (o.flags & NOT_EXTENSIBLE != 0 && (elems || !frozen) && o.props.iter().all(|(_, p)| p.flags & C == 0 && (!frozen || p.flags & W == 0 || matches!(p.slot, Slot::A(_)))))
    }
    vm.def(c, "isFrozen", 1, |_, _, a| Ok(arg(a, 0).obj().is_none_or(|o| locked(o, true)).into()));
    vm.def(c, "isSealed", 1, |_, _, a| Ok(arg(a, 0).obj().is_none_or(|o| locked(o, false)).into()));
    vm.def(c, "isExtensible", 1, |_, _, a| Ok(arg(a, 0).obj().is_some_and(|o| o.flags & NOT_EXTENSIBLE == 0).into()));
    vm.def(c, "hasOwn", 2, |vm, _, a| {
        let o = vm.to_object(&arg(a, 0))?;
        let k = vm.to_key(&arg(a, 1))?;
        Ok(vm.has_own(o, k)?.into())
    });

    vm.def(p, "hasOwnProperty", 1, |vm, t, a| {
        let k = vm.to_key(&arg(a, 0))?;
        let o = vm.to_object(t)?;
        Ok(vm.has_own(o, k)?.into())
    });
    vm.def(p, "isPrototypeOf", 1, |vm, t, a| {
        let mut o = arg(a, 0).obj();
        while let Some(x) = o {
            o = vm.get_proto(x)?;
            if o.is_some() && o == t.obj() {
                return Ok(true.into());
            }
        }
        Ok(false.into())
    });
    vm.def(p, "propertyIsEnumerable", 1, |vm, t, a| {
        let k = vm.to_key(&arg(a, 0))?;
        let o = vm.to_object(t)?;
        Ok(vm.get_own(o, k)?.is_some_and(|p| p.enumerable()).into())
    });
    vm.def(p, "valueOf", 0, |vm, t, _| Ok(vm.to_object(t)?.into()));
    vm.def(p, "toLocaleString", 0, |vm, t, _| {
        let f = vm.get_v(t, Key::to_string)?;
        vm.call(&f, t, &[])
    });
    vm.def(p, "toString", 0, |vm, t, _| {
        let name = match t {
            Value::Undefined => "Undefined".to_string(),
            Value::Null => "Null".into(),
            _ => {
                let o = vm.to_object(t)?;
                match vm.get(o, Key::sym_to_string_tag)? {
                    Value::Str(s) => s.to_string(),
                    _ => match &o.kind {
                        Kind::Array(_) => "Array",
                        Kind::Arguments(_) => "Arguments",
                        Kind::Error => "Error",
                        Kind::Date(_) => "Date",
                        Kind::RegExp(_) => "RegExp",
                        Kind::Primitive(Value::Str(_)) => "String",
                        Kind::Primitive(Value::Num(_)) => "Number",
                        Kind::Primitive(Value::Bool(_)) => "Boolean",
                        _ if o.callable() => "Function",
                        _ => "Object",
                    }
                    .into(),
                }
            }
        };
        Ok(Value::from(format!("[object {name}]")))
    });
    vm.accessor(
        p,
        Key::proto,
        Some(|vm, t, _| {
            let o = vm.to_object(t)?;
            Ok(vm.get_proto(o)?.into())
        }),
        Some(|vm, t, a| {
            if let (Some(o), v @ (Value::Obj(_) | Value::Null)) = (t.obj(), arg(a, 0)) {
                vm.set_proto(o, v.obj())?;
            }
            Ok(U)
        }),
        C,
    );
    vm.def(p, "__defineGetter__", 2, |vm, t, a| legacy_accessor(vm, t, a, true));
    vm.def(p, "__defineSetter__", 2, |vm, t, a| legacy_accessor(vm, t, a, false));
    vm.def(p, "__lookupGetter__", 1, |vm, t, a| lookup_accessor(vm, t, a, true));
    vm.def(p, "__lookupSetter__", 1, |vm, t, a| lookup_accessor(vm, t, a, false));
}
fn legacy_accessor(vm: &mut Vm, t: &Value, a: &[Value], get: bool) -> R {
    let o = vm.to_object(t)?;
    let k = vm.to_key(&arg(a, 0))?;
    let d = vm.record(&[(if get { "get" } else { "set" }, arg(a, 1)), ("enumerable", true.into()), ("configurable", true.into())]);
    define(vm, o, k, &d)?;
    Ok(U)
}
fn lookup_accessor(vm: &mut Vm, t: &Value, a: &[Value], get: bool) -> R {
    let mut o = Some(vm.to_object(t)?);
    let k = vm.to_key(&arg(a, 0))?;
    while let Some(x) = o {
        if let Some(p) = vm.get_own(x, k)? {
            return Ok(match p.slot {
                Slot::A(a) => if get { a.0.clone() } else { a.1.clone() },
                _ => U,
            });
        }
        o = vm.get_proto(x)?;
    }
    Ok(U)
}

// ───────────────────────── Function ─────────────────────────

fn function(vm: &mut Vm) {
    let p = vm.p.function;
    fn build(vm: &mut Vm, a: &[Value], head: &str) -> R {
        let mut s: Vec<String> = a.iter().map(|v| vm.to_string(v)).collect::<R<_>>()?;
        let body = s.pop().unwrap_or_default();
        vm.run_script(&format!("({head} anonymous({}\n) {{\n{body}\n}})", s.join(",")), "Function", 0)
    }
    vm.ctor("Function", 1, p, |vm, _, a| build(vm, a, "function"));
    for (src, head) in [("(function*(){})", 0), ("(async function(){})", 1), ("(async function*(){})", 2)] {
        // The hidden constructors of generator and async functions.
        let _ = src;
        let proto = vm.heap.alloc(Some(p), Kind::Ordinary);
        let f: Native = match head {
            0 => |vm, _, a| build(vm, a, "function*"),
            1 => |vm, _, a| build(vm, a, "async function"),
            _ => |vm, _, a| build(vm, a, "async function*"),
        };
        let name = ["GeneratorFunction", "AsyncFunction", "AsyncGeneratorFunction"][head];
        vm.ctor(name, 1, proto, f);
        vm.tag(proto, name);
        let g = vm.global;
        g.m().props.remove(Key::new(name));
    }
    // Script gets past these two and `Reflect.apply` without running them: see `Vm::direct`.
    vm.p.call = vm.def(p, "call", 1, |vm, t, a| vm.call(t, &arg(a, 0), a.get(1..).unwrap_or(&[])));
    vm.p.apply = vm.def(p, "apply", 2, |vm, t, a| {
        let l = vm.list_of_args(&arg(a, 1))?;
        vm.call(t, &arg(a, 0), &l)
    });
    vm.def(p, "bind", 1, |vm, t, a| {
        let Some(f) = t.obj().filter(|f| f.callable()) else { return Err(vm.type_error("Bind must be called on a function")) };
        Ok(vm.heap.alloc(f.proto, Kind::Bound { target: f, this: arg(a, 0), args: a.get(1..).unwrap_or(&[]).to_vec() }).into())
    });
    vm.def(p, "toString", 0, |vm, t, _| {
        let Some(o) = t.obj().filter(|o| o.callable()) else { return Err(vm.type_error("Function.prototype.toString requires that 'this' be a Function")) };
        if let Kind::Function(c) = &o.kind {
            if let Some(Prop { slot: Slot::V(v), .. }) = o.props.get(super::vm::class_text_key()) {
                return Ok(v.clone());
            }
            if &*c.proto.src.url != "native" {
                let f = &c.proto.func;
                return Ok(Value::from(c.proto.src.text.get(f.text as usize..f.end as usize).unwrap_or("")));
            }
        }
        vm.materialize(o);
        let n = match o.props.get(Key::name) {
            Some(Prop { slot: Slot::V(Value::Str(s)), .. }) => s.to_string(),
            _ => String::new(),
        };
        Ok(Value::from(format!("function {n}() {{ [native code] }}")))
    });
    let f = vm.native("[Symbol.hasInstance]", 1, |vm, t, a| match t.obj() {
        Some(o) if o.callable() => Ok(vm.ordinary_instance_of(&arg(a, 0), o)?.into()),
        _ => Ok(false.into()),
    });
    if let Kind::Native { name, .. } = &mut f.m().kind {
        *name = Key::sym_has_instance;
    }
    p.m().props.set(Key::sym_has_instance, Prop::data(f.into(), 0));
}
impl Vm {
    pub fn list_of_args(&mut self, v: &Value) -> R<Vec<Value>> {
        if let Some(Kind::Arguments(a)) = v.obj().map(|o| &o.data().kind) {
            return Ok(a.iter().map(|v| v.clone().unhole()).collect());
        }
        self.list_of(v)
    }
}

// ───────────────────────── errors ─────────────────────────

fn errors(vm: &mut Vm) {
    fn make(vm: &mut Vm, a: &[Value], default: Obj, name: Key) -> R {
        // Called without `new`, the constructor still creates an error.
        let p = if vm.new_target.is_undef() {
            let c = vm.callee;
            vm.get(c, Key::prototype)?.obj().unwrap_or(default)
        } else {
            vm.proto_for(default)?
        };
        let _ = name;
        let e = vm.heap.alloc(Some(p), Kind::Error);
        if !arg(a, 0).is_undef() {
            let m = vm.to_str(&a[0])?;
            e.m().props.set(Key::message, Prop::data(m.into(), WC));
        }
        if let Some(o) = arg(a, 1).obj() {
            if vm.has(o, Key::cause)? {
                let c = vm.get(o, Key::cause)?;
                e.m().props.set(Key::cause, Prop::data(c, WC));
            }
        }
        vm.capture_stack(e);
        Ok(e.into())
    }
    let base = vm.p.error;
    let c = vm.ctor("Error", 1, base, |vm, _, a| make(vm, a, vm.p.error, Key::empty));
    base.m().props.set(Key::name, Prop::data("Error".into(), WC));
    base.m().props.set(Key::message, Prop::data("".into(), WC));
    vm.def(base, "toString", 0, |vm, t, _| {
        let Some(o) = t.obj() else { return Err(vm.type_error("Error.prototype.toString requires that 'this' be an Object")) };
        let (n, m) = (vm.get(o, Key::name)?, vm.get(o, Key::message)?);
        let n = if n.is_undef() { "Error".into() } else { vm.to_string(&n)? };
        let m = if m.is_undef() { String::new() } else { vm.to_string(&m)? };
        Ok(Value::from(if n.is_empty() { m } else if m.is_empty() { n } else { format!("{n}: {m}") }))
    });
    vm.def(c, "captureStackTrace", 1, |vm, _, a| {
        if let Some(o) = arg(a, 0).obj() {
            vm.capture_stack(o);
        }
        Ok(U)
    });
    vm.set_s(c, "stackTraceLimit", 10.0);
    macro_rules! sub {
        ($($n:literal $p:ident)*) => { $({
            let p = vm.heap.alloc(Some(base), Kind::Ordinary);
            vm.p.$p = p;
            p.m().props.set(Key::name, Prop::data($n.into(), WC));
            p.m().props.set(Key::message, Prop::data("".into(), WC));
            let k = vm.ctor($n, 1, p, |vm, _, a| make(vm, a, vm.p.$p, Key::empty));
            k.m().proto = Some(c);
        })* };
    }
    sub! { "TypeError" type_error "RangeError" range_error "SyntaxError" syntax_error "ReferenceError" reference_error "EvalError" eval_error "URIError" uri_error }
    let p = vm.heap.alloc(Some(base), Kind::Ordinary);
    vm.p.aggregate_error = p;
    p.m().props.set(Key::name, Prop::data("AggregateError".into(), WC));
    p.m().props.set(Key::message, Prop::data("".into(), WC));
    let k = vm.ctor("AggregateError", 2, p, |vm, _, a| {
        let e = make(vm, a.get(1..).unwrap_or(&[]), vm.p.aggregate_error, Key::empty)?;
        let l = vm.iterate(&arg(a, 0))?;
        let l = vm.array(l);
        e.obj().unwrap().m().props.set(Key::errors, Prop::data(l, WC));
        Ok(e)
    });
    k.m().proto = Some(c);
}

// ───────────────────────── iterators and generators ─────────────────────────

pub fn make_iter(vm: &mut Vm, src: Value, kind: IterKind) -> Value {
    let p = vm.p.builtin_iter;
    vm.heap.alloc(Some(p), Kind::Iter { src, pos: 0, kind }).into()
}
fn iterators(vm: &mut Vm) {
    let (it, ait, bi) = (vm.p.iterator, vm.p.async_iterator, vm.p.builtin_iter);
    vm.def_sym(it, Key::sym_iterator, "[Symbol.iterator]", 0, |_, t, _| Ok(t.clone()));
    vm.def_sym(ait, Key::sym_async_iterator, "[Symbol.asyncIterator]", 0, |_, t, _| Ok(t.clone()));
    let c = vm.ctor("Iterator", 0, it, |vm, _, _| {
        vm.need_new("Iterator")?;
        let p = vm.proto_for(vm.p.iterator)?;
        Ok(vm.heap.alloc(Some(p), Kind::Ordinary).into())
    });
    vm.def(c, "from", 1, |vm, _, a| Ok(vm.get_iter(&arg(a, 0))?.0));
    vm.p.iter_next = vm.def(bi, "next", 0, |vm, t, _| {
        let Some(o) = t.obj() else { return Err(vm.type_error("next method called on incompatible receiver")) };
        let r = vm.iter_step(o)?;
        let done = r.is_none();
        Ok(vm.iter_result(r.unwrap_or_default(), done))
    });
    vm.tag(bi, "Array Iterator");
    for (g, name) in [(vm.p.generator, "Generator"), (vm.p.async_generator, "AsyncGenerator")] {
        vm.def(g, "next", 1, |vm, t, a| vm.gen_resume(t, Mode::Next, arg(a, 0)));
        vm.def(g, "return", 1, |vm, t, a| vm.gen_resume(t, Mode::Return, arg(a, 0)));
        vm.def(g, "throw", 1, |vm, t, a| vm.gen_resume(t, Mode::Throw, arg(a, 0)));
        vm.tag(g, name);
    }
}

// ───────────────────────── Array ─────────────────────────

/// Clamps a relative index argument.
pub fn rel(vm: &mut Vm, v: &Value, len: usize, default: usize) -> R<usize> {
    if v.is_undef() {
        return Ok(default);
    }
    let n = vm.to_int(v)?;
    Ok(if n < 0.0 { (len as f64 + n).max(0.0) } else { n.min(len as f64) } as usize)
}
fn idx(vm: &mut Vm, i: usize) -> Key {
    if i < 1 << 31 {
        return Key::index(i as u32);
    }
    let _ = vm;
    Key::new(&i.to_string())
}
/// The elements themselves, when `o` is a plain array without holes.
fn dense(o: Obj) -> Option<&'static mut Vec<Value>> {
    if o.flags & (FROZEN | NOT_EXTENSIBLE) != 0 {
        return None;
    }
    match &mut o.m().kind {
        // SAFETY of the lifetime: callers never run script while using the borrow.
        Kind::Array(a) if !a.iter().any(|v| matches!(v, Value::Empty)) => Some(unsafe { &mut *(a as *mut Vec<Value>) }),
        _ => None,
    }
}
fn at(vm: &mut Vm, o: Obj, i: usize) -> R {
    if let Kind::Array(a) = &o.kind {
        if let Some(v) = a.get(i) {
            if !matches!(v, Value::Empty) {
                return Ok(v.clone());
            }
        }
    }
    let k = idx(vm, i);
    vm.get(o, k)
}
fn present(vm: &mut Vm, o: Obj, i: usize) -> R<bool> {
    if let Kind::Array(a) = &o.kind {
        if a.get(i).is_some_and(|v| !matches!(v, Value::Empty)) {
            return Ok(true);
        }
    }
    let k = idx(vm, i);
    vm.has(o, k)
}
fn callback(vm: &mut Vm, a: &[Value]) -> R {
    let f = arg(a, 0);
    if f.callable() { Ok(f) } else { Err(vm.type_error(format!("{} is not a function", vm.brief(&f)))) }
}
/// Calls `f(element, index, array)` for every present element until it returns `Some`.
fn each<T>(vm: &mut Vm, t: &Value, a: &[Value], holes: bool, mut then: impl FnMut(&mut Vm, usize, Value, Value) -> R<Option<T>>) -> R<Option<T>> {
    let o = vm.to_object(t)?;
    let n = vm.length_of(o)?;
    let f = callback(vm, a)?;
    let this = arg(a, 1);
    for i in 0..n {
        if !holes && !present(vm, o, i)? {
            continue;
        }
        let v = at(vm, o, i)?;
        let r = vm.call(&f, &this, &[v.clone(), Value::from(i), o.into()])?;
        if let Some(x) = then(vm, i, v, r)? {
            return Ok(Some(x));
        }
    }
    Ok(None)
}
fn find_last(vm: &mut Vm, t: &Value, a: &[Value]) -> R<Option<(usize, Value)>> {
    let o = vm.to_object(t)?;
    let f = callback(vm, a)?;
    for i in (0..vm.length_of(o)?).rev() {
        let v = at(vm, o, i)?;
        if vm.call(&f, &arg(a, 1), &[v.clone(), Value::from(i), o.into()])?.truthy() {
            return Ok(Some((i, v)));
        }
    }
    Ok(None)
}
/// Result array honouring subclassing (`constructor[Symbol.species]`).
fn species(vm: &mut Vm, o: Obj, items: Vec<Value>) -> R {
    if o.array().is_none() || o.proto == Some(vm.p.array) {
        return Ok(vm.array(items));
    }
    let mut c = vm.get(o, Key::constructor)?;
    if let Value::Obj(k) = c {
        c = vm.get(k, Key::sym_species)?;
    }
    if c.is_nullish() || !vm.is_ctor(&c) {
        return Ok(vm.array(items));
    }
    let r = vm.construct(&c, &[Value::Num(0.0)], &c)?;
    let ro = r.obj().unwrap();
    if let Kind::Array(a) = &mut ro.m().kind {
        *a = items;
        return Ok(r);
    }
    for (i, v) in items.into_iter().enumerate() {
        vm.define_own(ro, Key::index(i as u32), Prop::data(v, WEC))?;
    }
    Ok(r)
}
/// Stable merge sort with a script comparator.
pub fn sort_values(vm: &mut Vm, v: Vec<Value>, cmp: &Value) -> R<Vec<Value>> {
    vm.reserve(v.len() * 2 * size_of::<Value>())?;
    let undef = v.iter().filter(|x| x.is_undef()).count();
    let mut v: Vec<Value> = v.into_iter().filter(|x| !x.is_undef()).collect();
    if cmp.is_undef() {
        let mut k = v.iter().map(|x| Ok((vm.to_str(x)?, x.clone()))).collect::<R<Vec<_>>>()?;
        k.sort_by(|a, b| a.0.cmp(&b.0));
        v = k.into_iter().map(|x| x.1).collect();
    } else {
        let n = v.len();
        let mut width = 8;
        for c in v.chunks_mut(width) {
            for i in 1..c.len() {
                let mut j = i;
                while j > 0 {
                    let r = vm.call(cmp, &U, &[c[j - 1].clone(), c[j].clone()])?;
                    if vm.to_number(&r)? <= 0.0 || r.is_undef() {
                        break;
                    }
                    c.swap(j - 1, j);
                    j -= 1;
                }
            }
        }
        while width < n {
            let mut out = Vec::with_capacity(n.min(1 << 16));
            for c in v.chunks(width * 2) {
                let (a, b) = c.split_at(width.min(c.len()));
                let (mut i, mut j) = (0, 0);
                while i < a.len() && j < b.len() {
                    let r = vm.call(cmp, &U, &[a[i].clone(), b[j].clone()])?;
                    if vm.to_number(&r)? > 0.0 {
                        out.push(b[j].clone());
                        j += 1;
                    } else {
                        out.push(a[i].clone());
                        i += 1;
                    }
                }
                out.extend_from_slice(&a[i..]);
                out.extend_from_slice(&b[j..]);
            }
            v = out;
            width *= 2;
        }
    }
    v.extend(std::iter::repeat_n(U, undef));
    Ok(v)
}
fn is_array(v: &Value) -> bool {
    let mut at = v.obj();
    while let Some(o) = at {
        at = match &o.data().kind {
            Kind::Array(_) => return true,
            Kind::Proxy(p) => p.map(|p| p.0),
            _ => return false,
        };
    }
    false
}
fn flatten(vm: &mut Vm, v: &Value, depth: f64, out: &mut Vec<Value>) -> R<()> {
    vm.check_stack()?;
    let o = v.obj().unwrap();
    for i in 0..vm.length_of(o)? {
        if !present(vm, o, i)? {
            continue;
        }
        let x = at(vm, o, i)?;
        if depth >= 1.0 && is_array(&x) { flatten(vm, &x, depth - 1.0, out)? } else { out.push(x) }
    }
    Ok(())
}
/// Rewrites an array-like with new contents.
fn replace_all(vm: &mut Vm, o: Obj, v: Vec<Value>) -> R<()> {
    if let Some(d) = dense(o) {
        *d = v;
        return Ok(());
    }
    let old = vm.length_of(o)?;
    let n = v.len();
    for (i, x) in v.into_iter().enumerate() {
        let k = idx(vm, i);
        vm.set(o, k, x)?;
    }
    for i in n..old {
        let k = idx(vm, i);
        vm.delete(o, k)?;
    }
    vm.set(o, Key::length, Value::from(n))
}
fn index_of(vm: &mut Vm, t: &Value, a: &[Value], eq: fn(&Value, &Value) -> bool, holes: bool) -> R<Option<usize>> {
    let o = vm.to_object(t)?;
    let n = vm.length_of(o)?;
    let from = rel(vm, &arg(a, 1), n, 0)?;
    let x = arg(a, 0);
    if let Kind::Array(v) | Kind::Arguments(v) = &o.kind {
        if v.len() == n {
            return Ok(v[from.min(n)..].iter().position(|y| if let Value::Empty = y { holes && x.is_undef() } else { eq(y, &x) }).map(|i| i + from));
        }
    }
    for i in from..n {
        if (holes || present(vm, o, i)?) && eq(&at(vm, o, i)?, &x) {
            return Ok(Some(i));
        }
    }
    Ok(None)
}

thread_local!(static ACTIVE: std::cell::RefCell<Vec<Obj>> = const { std::cell::RefCell::new(vec![]) });
/// Forgets the arrays that `join` was working on when a page ended.
pub fn forget() {
    ACTIVE.with(|x| x.borrow_mut().clear());
}

fn array(vm: &mut Vm) {
    let p = vm.p.array;
    let c = vm.ctor("Array", 1, p, |vm, _, a| {
        let p = vm.proto_for(vm.p.array)?;
        let o = vm.heap.alloc(Some(p), Kind::Array(vec![]));
        match a {
            [Value::Num(n)] => {
                if *n < 0.0 || n.fract() != 0.0 || *n > u32::MAX as f64 {
                    return Err(vm.range_error("Invalid array length"));
                }
                vm.resize_array(o, *n as usize)?;
            }
            _ => o.m().kind = Kind::Array(a.to_vec()),
        }
        Ok(o.into())
    });
    vm.accessor(c, Key::sym_species, Some(|_, t, _| Ok(t.clone())), None, C);
    vm.def(c, "isArray", 1, |_, _, a| Ok(is_array(&arg(a, 0)).into()));
    fn build(vm: &mut Vm, t: &Value, items: Vec<Value>) -> R {
        if !vm.is_ctor(t) || t.obj() == vm.get(vm.p.array, Key::constructor)?.obj() {
            return Ok(vm.array(items));
        }
        let r = vm.construct(t, &[], t)?;
        let o = r.obj().unwrap();
        replace_all(vm, o, items)?;
        Ok(r)
    }
    vm.def(c, "of", 0, |vm, t, a| build(vm, t, a.to_vec()));
    vm.def(c, "from", 1, |vm, t, a| {
        let (src, f) = (arg(a, 0), arg(a, 1));
        if src.is_nullish() {
            return Err(vm.type_error(format!("{} is not iterable", vm.brief(&src))));
        }
        if !f.is_undef() && !f.callable() {
            return Err(vm.type_error(format!("{} is not a function", vm.brief(&f))));
        }
        let it = vm.get_v(&src, Key::sym_iterator)?;
        let mut items = if it.is_nullish() {
            let o = vm.to_object(&src)?;
            vm.list_of(&o.into())?
        } else {
            vm.iterate(&src)?
        };
        if !f.is_undef() {
            for (i, v) in items.iter_mut().enumerate() {
                *v = vm.call(&f, &arg(a, 2), &[v.clone(), Value::from(i)])?;
            }
        }
        build(vm, t, items)
    });

    vm.def(p, "push", 1, |vm, t, a| {
        if let Some(o) = t.obj() {
            if let (Kind::Array(v), 0) = (&mut o.m().kind, o.flags & (FROZEN | NOT_EXTENSIBLE)) {
                // Growing copies everything to twice the space.
                if v.len() > 1 << 20 && v.len() + a.len() > v.capacity() {
                    vm.reserve(v.len() * 2 * size_of::<Value>())?;
                }
                v.extend_from_slice(a);
                return Ok(Value::from(v.len()));
            }
        }
        let o = vm.to_object(t)?;
        let mut n = vm.length_of(o)?;
        for v in a {
            let k = idx(vm, n);
            vm.set(o, k, v.clone())?;
            n += 1;
        }
        vm.set(o, Key::length, Value::from(n))?;
        Ok(Value::from(n))
    });
    vm.def(p, "pop", 0, |vm, t, _| {
        let o = vm.to_object(t)?;
        if let Some(v) = dense(o) {
            return Ok(v.pop().unwrap_or(U));
        }
        let n = vm.length_of(o)?;
        if n == 0 {
            vm.set(o, Key::length, Value::Num(0.0))?;
            return Ok(U);
        }
        let v = at(vm, o, n - 1)?;
        let k = idx(vm, n - 1);
        vm.delete(o, k)?;
        vm.set(o, Key::length, Value::from(n - 1))?;
        Ok(v)
    });
    vm.def(p, "shift", 0, |vm, t, _| {
        let o = vm.to_object(t)?;
        if let Some(v) = dense(o) {
            return Ok(if v.is_empty() { U } else { v.remove(0) });
        }
        splice(vm, o, 0, 1, &[]).map(|r| r.into_iter().next().unwrap_or(U).unhole())
    });
    vm.def(p, "unshift", 1, |vm, t, a| {
        let o = vm.to_object(t)?;
        if !a.is_empty() {
            splice(vm, o, 0, 0, a)?;
        }
        Ok(Value::from(vm.length_of(o)?))
    });
    /// Removes `del` items at `st`, inserting `ins`; returns the removed ones.
    fn splice(vm: &mut Vm, o: Obj, st: usize, del: usize, ins: &[Value]) -> R<Vec<Value>> {
        if let (Some(v), false) = (o.array(), ins.is_empty()) {
            vm.reserve_values(v.len() + ins.len())?;
        }
        if let (Kind::Array(v), 0) = (&mut o.m().kind, o.flags & (FROZEN | NOT_EXTENSIBLE)) {
            let st = st.min(v.len());
            let e = (st + del).min(v.len());
            return Ok(v.splice(st..e, ins.iter().cloned()).collect());
        }
        let n = vm.length_of(o)?;
        let mut all = (0..n).map(|i| at(vm, o, i)).collect::<R<Vec<_>>>()?;
        let st = st.min(n);
        let r = all.splice(st..(st + del).min(n), ins.iter().cloned()).collect();
        replace_all(vm, o, all)?;
        Ok(r)
    }
    vm.def(p, "splice", 2, |vm, t, a| {
        let o = vm.to_object(t)?;
        let n = vm.length_of(o)?;
        let st = rel(vm, &arg(a, 0), n, 0)?;
        let del = match a.len() {
            0 => 0,
            1 => n - st,
            _ => vm.to_int(&a[1])?.clamp(0.0, (n - st) as f64) as usize,
        };
        let r = splice(vm, o, st, del, a.get(2..).unwrap_or(&[]))?;
        species(vm, o, r)
    });
    vm.def(p, "slice", 2, |vm, t, a| {
        let o = vm.to_object(t)?;
        let n = vm.length_of(o)?;
        let st = rel(vm, &arg(a, 0), n, 0)?;
        let e = rel(vm, &arg(a, 1), n, n)?.max(st);
        if let Kind::Array(v) | Kind::Arguments(v) = &o.kind {
            if v.len() >= e {
                vm.reserve_values(e - st)?;
                let r = v[st..e].to_vec();
                return species(vm, o, r);
            }
        }
        let mut r = Vec::with_capacity((e - st).min(1 << 16));
        for i in st..e {
            r.push(if present(vm, o, i)? { at(vm, o, i)? } else { Value::Empty });
        }
        species(vm, o, r)
    });
    vm.def(p, "concat", 1, |vm, t, a| {
        let o = vm.to_object(t)?;
        let mut out = vec![];
        for v in std::iter::once(&Value::Obj(o)).chain(a) {
            let spread = match v.obj() {
                Some(x) => {
                    let s = vm.get(x, Key::sym_concat_spreadable)?;
                    if s.is_undef() { is_array(v) } else { s.truthy() }
                }
                None => false,
            };
            match v.obj() {
                Some(x) if spread => {
                    if let Kind::Array(e) = &x.kind {
                        // Growing copies what is there already.
                        vm.reserve((out.len() * 2 + e.len()) * size_of::<Value>())?;
                        if out.is_empty() {
                            out.reserve_exact(e.len());
                        }
                        out.extend_from_slice(e);
                    } else {
                        out.extend(vm.list_of(v)?);
                    }
                }
                _ => out.push(v.clone()),
            }
        }
        species(vm, o, out)
    });
    vm.def(p, "join", 1, |vm, t, a| {
        let o = vm.to_object(t)?;
        let sep = if arg(a, 0).is_undef() { JsStr::ascii(b",") } else { vm.to_str(&a[0])? };
        if ACTIVE.with(|x| x.borrow().contains(&o)) {
            return Ok("".into());
        }
        ACTIVE.with(|x| x.borrow_mut().push(o));
        let r = (|| {
            let n = vm.length_of(o)?;
            let mut parts = Vec::with_capacity(n.min(1 << 20));
            for i in 0..n {
                let v = at(vm, o, i)?;
                parts.push(if v.is_nullish() { JsStr::ascii(b"") } else { vm.to_str(&v)? });
            }
            join(vm, &parts, &sep).map(Value::Str)
        })();
        ACTIVE.with(|x| x.borrow_mut().pop());
        r
    });
    vm.def(p, "toString", 0, |vm, t, _| {
        let f = vm.get_v(t, Key::join)?;
        if f.callable() { vm.call(&f, t, &[]) } else { Ok("[object Object]".into()) }
    });
    vm.def(p, "toLocaleString", 0, |vm, t, a| {
        let mut out = vec![];
        for v in vm.list_of(t)? {
            out.push(if v.is_nullish() {
                JsStr::ascii(b"")
            } else {
                let f = vm.get_v(&v, Key::new("toLocaleString"))?;
                let r = vm.call(&f, &v, a)?;
                vm.to_str(&r)?
            });
        }
        join(vm, &out, &JsStr::ascii(b",")).map(Value::Str)
    });
    vm.def(p, "reverse", 0, |vm, t, _| {
        let o = vm.to_object(t)?;
        if let (Kind::Array(v), 0) = (&mut o.m().kind, o.flags & FROZEN) {
            v.reverse();
            return Ok(o.into());
        }
        let mut v = vm.list_of(&o.into())?;
        v.reverse();
        replace_all(vm, o, v)?;
        Ok(o.into())
    });
    vm.def(p, "sort", 1, |vm, t, a| {
        let o = vm.to_object(t)?;
        if !arg(a, 0).is_undef() {
            callback(vm, a)?;
        }
        let n = vm.length_of(o)?;
        let mut v = vec![];
        for i in 0..n {
            if present(vm, o, i)? {
                v.push(at(vm, o, i)?);
            }
        }
        let mut v = sort_values(vm, v, &arg(a, 0))?;
        if let (Kind::Array(d), 0) = (&mut o.m().kind, o.flags & FROZEN) {
            v.resize(n, Value::Empty);
            *d = v;
            return Ok(o.into());
        }
        replace_all(vm, o, v)?;
        Ok(o.into())
    });
    vm.def(p, "forEach", 1, |vm, t, a| each(vm, t, a, false, |_, _, _, _| Ok(None::<()>)).map(|_| U));
    vm.def(p, "map", 1, |vm, t, a| {
        let o = vm.to_object(t)?;
        let n = vm.length_of(o)?;
        let mut out = vec![Value::Empty; n.min(100_000_000)];
        each(vm, t, a, false, |_, i, _, r| {
            out[i] = r;
            Ok(None::<()>)
        })?;
        species(vm, o, out)
    });
    vm.def(p, "filter", 1, |vm, t, a| {
        let mut out = vec![];
        each(vm, t, a, false, |_, _, v, r| {
            if r.truthy() {
                out.push(v);
            }
            Ok(None::<()>)
        })?;
        let o = vm.to_object(t)?;
        species(vm, o, out)
    });
    vm.def(p, "some", 1, |vm, t, a| Ok(each(vm, t, a, false, |_, _, _, r| Ok(r.truthy().then_some(())))?.is_some().into()));
    vm.def(p, "every", 1, |vm, t, a| Ok(each(vm, t, a, false, |_, _, _, r| Ok((!r.truthy()).then_some(())))?.is_none().into()));
    vm.def(p, "find", 1, |vm, t, a| Ok(each(vm, t, a, true, |_, _, v, r| Ok(r.truthy().then_some(v)))?.unwrap_or(U)));
    vm.def(p, "findIndex", 1, |vm, t, a| Ok(Value::Num(each(vm, t, a, true, |_, i, _, r| Ok(r.truthy().then_some(i as f64)))?.unwrap_or(-1.0))));
    vm.def(p, "findLast", 1, |vm, t, a| Ok(find_last(vm, t, a)?.map_or(U, |x| x.1)));
    vm.def(p, "findLastIndex", 1, |vm, t, a| Ok(Value::Num(find_last(vm, t, a)?.map_or(-1.0, |x| x.0 as f64))));
    fn reduce(vm: &mut Vm, t: &Value, a: &[Value], right: bool) -> R {
        let o = vm.to_object(t)?;
        let n = vm.length_of(o)?;
        let f = callback(vm, a)?;
        let mut acc = a.get(1).cloned();
        for i in 0..n {
            let i = if right { n - 1 - i } else { i };
            if !present(vm, o, i)? {
                continue;
            }
            let v = at(vm, o, i)?;
            acc = Some(match acc {
                None => v,
                Some(x) => vm.call(&f, &U, &[x, v, Value::from(i), o.into()])?,
            });
        }
        acc.ok_or_else(|| vm.type_error("Reduce of empty array with no initial value"))
    }
    vm.def(p, "reduce", 1, |vm, t, a| reduce(vm, t, a, false));
    vm.def(p, "reduceRight", 1, |vm, t, a| reduce(vm, t, a, true));
    vm.def(p, "indexOf", 1, |vm, t, a| Ok(Value::Num(index_of(vm, t, a, Value::strict_eq, false)?.map_or(-1.0, |i| i as f64))));
    vm.def(p, "includes", 1, |vm, t, a| Ok(index_of(vm, t, a, Value::same_value_zero, true)?.is_some().into()));
    vm.def(p, "lastIndexOf", 1, |vm, t, a| {
        let o = vm.to_object(t)?;
        let n = vm.length_of(o)?;
        let from = match a.get(1) {
            Some(v) => {
                let i = vm.to_int(v)?;
                if i < 0.0 { n as f64 + i } else { i.min(n as f64 - 1.0) }
            }
            None => n as f64 - 1.0,
        };
        let mut i = from;
        while i >= 0.0 {
            if at(vm, o, i as usize)?.strict_eq(&arg(a, 0)) {
                return Ok(Value::Num(i));
            }
            i -= 1.0;
        }
        Ok(Value::Num(-1.0))
    });
    vm.def(p, "fill", 1, |vm, t, a| {
        let o = vm.to_object(t)?;
        let n = vm.length_of(o)?;
        let st = rel(vm, &arg(a, 1), n, 0)?;
        for i in st..rel(vm, &arg(a, 2), n, n)? {
            let k = idx(vm, i);
            vm.set(o, k, arg(a, 0))?;
        }
        Ok(o.into())
    });
    vm.def(p, "copyWithin", 2, |vm, t, a| {
        let o = vm.to_object(t)?;
        let mut v = vm.list_of(&o.into())?;
        let n = v.len();
        let (to, st) = (rel(vm, &arg(a, 0), n, 0)?, rel(vm, &arg(a, 1), n, 0)?);
        let e = rel(vm, &arg(a, 2), n, n)?.max(st);
        let part = v[st..e].to_vec();
        for (i, x) in part.into_iter().enumerate().take(n - to) {
            v[to + i] = x;
        }
        replace_all(vm, o, v)?;
        Ok(o.into())
    });
    vm.def(p, "at", 1, |vm, t, a| {
        let o = vm.to_object(t)?;
        let n = vm.length_of(o)? as f64;
        let i = vm.to_int(&arg(a, 0))?;
        let i = if i < 0.0 { n + i } else { i };
        if i < 0.0 || i >= n { Ok(U) } else { at(vm, o, i as usize) }
    });
    vm.def(p, "flat", 0, |vm, t, a| {
        let d = if arg(a, 0).is_undef() { 1.0 } else { vm.to_int(&a[0])? };
        let mut out = vec![];
        let o = vm.to_object(t)?;
        flatten(vm, &o.into(), d, &mut out)?;
        Ok(vm.array(out))
    });
    vm.def(p, "flatMap", 1, |vm, t, a| {
        let mut out = vec![];
        each(vm, t, a, false, |vm, _, _, r| {
            if is_array(&r) { flatten(vm, &r, 0.0, &mut out)? } else { out.push(r) }
            Ok(None::<()>)
        })?;
        Ok(vm.array(out))
    });
    vm.def(p, "toReversed", 0, |vm, t, _| {
        let mut v = vm.list_of(t)?;
        v.reverse();
        Ok(vm.array(v))
    });
    vm.def(p, "toSorted", 1, |vm, t, a| {
        let v = vm.list_of(t)?;
        let v = sort_values(vm, v, &arg(a, 0))?;
        Ok(vm.array(v))
    });
    vm.def(p, "toSpliced", 2, |vm, t, a| {
        let v = vm.list_of(t)?;
        let r = vm.array(v);
        let f = vm.get(vm.p.array, Key::new("splice"))?;
        vm.call(&f, &r, a)?;
        Ok(r)
    });
    vm.def(p, "with", 2, |vm, t, a| {
        let mut v = vm.list_of(t)?;
        let i = vm.to_int(&arg(a, 0))?;
        let i = if i < 0.0 { v.len() as f64 + i } else { i };
        if i < 0.0 || i >= v.len() as f64 {
            return Err(vm.range_error("Invalid index"));
        }
        v[i as usize] = arg(a, 1);
        Ok(vm.array(v))
    });
    fn iter(vm: &mut Vm, t: &Value, k: IterKind) -> R {
        let o = vm.to_object(t)?;
        Ok(make_iter(vm, o.into(), k))
    }
    vm.def(p, "keys", 0, |vm, t, _| iter(vm, t, IterKind::Keys));
    vm.def(p, "entries", 0, |vm, t, _| iter(vm, t, IterKind::Entries));
    vm.p.array_values = vm.def(p, "values", 0, |vm, t, _| iter(vm, t, IterKind::Values));
    let v = vm.p.array_values;
    p.m().props.set(Key::sym_iterator, Prop::data(v.into(), WC));
}
pub fn join(vm: &mut Vm, parts: &[JsStr], sep: &JsStr) -> R<JsStr> {
    let all = parts.iter().map(|p| p.len()).sum::<usize>() + parts.len().saturating_sub(1) * sep.len();
    if all > 1 << 29 {
        return Err(vm.range_error("Invalid string length"));
    }
    Ok(join_short(parts, sep))
}
fn join_short(parts: &[JsStr], sep: &JsStr) -> JsStr {
    if parts.iter().chain([sep]).all(|p| matches!(p.view(), View::A(_))) {
        let mut v = Vec::with_capacity(parts.iter().map(|p| p.len() + sep.len()).sum());
        for (i, p) in parts.iter().enumerate() {
            if i > 0 {
                v.extend_from_slice(sep.as_ascii().unwrap().as_bytes());
            }
            v.extend_from_slice(p.as_ascii().unwrap().as_bytes());
        }
        return JsStr::ascii(&v);
    }
    let s = sep.units();
    let mut v = vec![];
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            v.extend_from_slice(&s);
        }
        v.extend(p.units());
    }
    JsStr::utf16(&v)
}

// ───────────────────────── Number, Boolean, Symbol, BigInt ─────────────────────────

fn primitives(vm: &mut Vm) {
    fn this_num(vm: &mut Vm, t: &Value) -> R<f64> {
        match t {
            Value::Num(n) => Ok(*n),
            Value::Obj(o) => match &o.kind {
                Kind::Primitive(Value::Num(n)) => Ok(*n),
                _ => Err(vm.type_error("Number.prototype method requires that 'this' be a Number")),
            },
            _ => Err(vm.type_error("Number.prototype method requires that 'this' be a Number")),
        }
    }
    fn wrap(vm: &mut Vm, v: Value, p: Obj) -> R {
        if vm.new_target.is_undef() {
            return Ok(v);
        }
        let p = vm.proto_for(p)?;
        Ok(vm.heap.alloc(Some(p), Kind::Primitive(v)).into())
    }
    let p = vm.p.number;
    let c = vm.ctor("Number", 1, p, |vm, _, a| {
        let n = match a.first() {
            None => 0.0,
            Some(v) => match vm.to_numeric(v)? {
                Value::Big(b) => b.to_f64(),
                Value::Num(n) => n,
                _ => unreachable!(),
            },
        };
        wrap(vm, Value::Num(n), vm.p.number)
    });
    for (n, v) in [("MAX_SAFE_INTEGER", 9007199254740991.0), ("MIN_SAFE_INTEGER", -9007199254740991.0), ("MAX_VALUE", f64::MAX), ("MIN_VALUE", 5e-324), ("EPSILON", f64::EPSILON), ("POSITIVE_INFINITY", f64::INFINITY), ("NEGATIVE_INFINITY", f64::NEG_INFINITY), ("NaN", f64::NAN)] {
        vm.constant(c, n, v);
    }
    let n = |a: &[Value]| if let Some(Value::Num(n)) = a.first() { *n } else { f64::NAN };
    let _ = n;
    fn num0(a: &[Value]) -> f64 {
        if let Some(Value::Num(n)) = a.first() { *n } else { f64::NAN }
    }
    vm.def(c, "isInteger", 1, |_, _, a| Ok((num0(a).is_finite() && num0(a).fract() == 0.0).into()));
    vm.def(c, "isSafeInteger", 1, |_, _, a| Ok((num0(a).fract() == 0.0 && num0(a).abs() <= 9007199254740991.0).into()));
    vm.def(c, "isFinite", 1, |_, _, a| Ok(num0(a).is_finite().into()));
    vm.def(c, "isNaN", 1, |_, _, a| Ok((matches!(a.first(), Some(Value::Num(_))) && num0(a).is_nan()).into()));
    vm.def(p, "toString", 1, |vm, t, a| {
        let n = this_num(vm, t)?;
        let r = if arg(a, 0).is_undef() { 10.0 } else { vm.to_int(&a[0])? };
        if !(2.0..=36.0).contains(&r) {
            return Err(vm.range_error("toString() radix must be between 2 and 36"));
        }
        if r == 10.0 { Ok(vm.to_str(&Value::Num(n))?.into()) } else { Ok(num::to_radix(n, r as u32).into()) }
    });
    fn digits(vm: &mut Vm, a: &[Value], lo: f64, name: &str) -> R<usize> {
        let d = vm.to_int(&arg(a, 0))?;
        if !(lo..=100.0).contains(&d) {
            return Err(vm.range_error(format!("{name}() argument must be between {lo} and 100")));
        }
        Ok(d as usize)
    }
    vm.def(p, "toFixed", 1, |vm, t, a| {
        let n = this_num(vm, t)?;
        let d = digits(vm, a, 0.0, "toFixed")?;
        Ok(num::to_fixed(n, d).into())
    });
    vm.def(p, "toPrecision", 1, |vm, t, a| {
        let n = this_num(vm, t)?;
        if arg(a, 0).is_undef() {
            return Ok(num::to_string(n).into());
        }
        let d = digits(vm, a, 1.0, "toPrecision")?;
        Ok(num::to_precision(n, d).into())
    });
    vm.def(p, "toExponential", 1, |vm, t, a| {
        let n = this_num(vm, t)?;
        let d = if arg(a, 0).is_undef() { None } else { Some(digits(vm, a, 0.0, "toExponential")?) };
        Ok(num::to_exponential(n, d).into())
    });
    vm.def(p, "valueOf", 0, |vm, t, _| Ok(this_num(vm, t)?.into()));

    let p = vm.p.boolean;
    vm.ctor("Boolean", 1, p, |vm, _, a| wrap(vm, arg(a, 0).truthy().into(), vm.p.boolean));
    fn this_bool(vm: &mut Vm, t: &Value) -> R<bool> {
        match (t, t.obj().map(|o| &o.data().kind)) {
            (Value::Bool(b), _) | (_, Some(Kind::Primitive(Value::Bool(b)))) => Ok(*b),
            _ => Err(vm.type_error("Boolean.prototype method requires that 'this' be a Boolean")),
        }
    }
    vm.def(p, "toString", 0, |vm, t, _| Ok(this_bool(vm, t)?.to_string().into()));
    vm.def(p, "valueOf", 0, |vm, t, _| Ok(this_bool(vm, t)?.into()));

    let p = vm.p.symbol;
    let c = vm.ctor("Symbol", 0, p, |vm, _, a| {
        if !vm.new_target.is_undef() {
            return Err(vm.type_error("Symbol is not a constructor"));
        }
        let d = if arg(a, 0).is_undef() { JsStr::ascii(b"") } else { vm.to_str(&a[0])? };
        Ok(Value::Sym(Key::symbol(&d)))
    });
    for (n, k) in Key::well_known() {
        vm.constant(c, n, Value::Sym(k));
    }
    vm.def(c, "for", 1, |vm, _, a| {
        let s = vm.to_str(&arg(a, 0))?;
        let k = *vm.symbols.entry(s.clone()).or_insert_with(|| Key::symbol(&s));
        Ok(Value::Sym(k))
    });
    vm.def(c, "keyFor", 1, |vm, _, a| {
        let Value::Sym(k) = arg(a, 0) else { return Err(vm.type_error("not a symbol")) };
        Ok(vm.symbols.iter().find(|e| *e.1 == k).map_or(U, |e| Value::Str(e.0.clone())))
    });
    fn this_sym(vm: &mut Vm, t: &Value) -> R<Key> {
        match (t, t.obj().map(|o| &o.data().kind)) {
            (Value::Sym(k), _) | (_, Some(Kind::Primitive(Value::Sym(k)))) => Ok(*k),
            _ => Err(vm.type_error("Symbol.prototype method requires that 'this' be a Symbol")),
        }
    }
    vm.def(p, "toString", 0, |vm, t, _| Ok(format!("Symbol({})", this_sym(vm, t)?).into()));
    vm.def(p, "valueOf", 0, |vm, t, _| Ok(Value::Sym(this_sym(vm, t)?)));
    vm.getter(p, "description", |vm, t, _| Ok(this_sym(vm, t)?.to_js().into()));
    vm.def_sym(p, Key::sym_to_primitive, "[Symbol.toPrimitive]", 1, |vm, t, _| Ok(Value::Sym(this_sym(vm, t)?)));
    vm.tag(p, "Symbol");

    let p = vm.p.bigint;
    fn big(vm: &mut Vm, v: &Value) -> R<Big> {
        Ok(match vm.to_primitive(v, "number")? {
            Value::Big(b) => (*b).clone(),
            Value::Bool(b) => Big::from(b as u64),
            Value::Num(n) if n.fract() == 0.0 => Big::from_f64(n),
            Value::Num(n) => return Err(vm.range_error(format!("The number {} cannot be converted to a BigInt because it is not an integer", num::to_string(n)))),
            Value::Str(s) => {
                let s = s.to_string();
                Big::parse(&s).ok_or_else(|| vm.error(vm.p.syntax_error, &format!("Cannot convert {s} to a BigInt")))?
            }
            v => return Err(vm.type_error(format!("Cannot convert {} to a BigInt", vm.brief(&v)))),
        })
    }
    let c = vm.ctor("BigInt", 1, p, |vm, _, a| {
        if !vm.new_target.is_undef() {
            return Err(vm.type_error("BigInt is not a constructor"));
        }
        Ok(Value::Big(std::rc::Rc::new(big(vm, &arg(a, 0))?)))
    });
    fn bits(vm: &mut Vm, a: &[Value]) -> R<usize> {
        let n = vm.to_int(&arg(a, 0))?;
        if (0.0..=16777216.0).contains(&n) { Ok(n as usize) } else { Err(vm.range_error("Invalid value: not (convertible to) a safe integer")) }
    }
    vm.def(c, "asUintN", 2, |vm, _, a| {
        let n = bits(vm, a)?;
        let v = big(vm, &arg(a, 1))?;
        Ok(Value::Big(std::rc::Rc::new(v.wrap(n, false))))
    });
    vm.def(c, "asIntN", 2, |vm, _, a| {
        let n = bits(vm, a)?;
        let v = big(vm, &arg(a, 1))?;
        Ok(Value::Big(std::rc::Rc::new(v.wrap(n, true))))
    });
    vm.def(p, "toString", 0, |vm, t, a| {
        let v = match (t, t.obj().map(|o| &o.data().kind)) {
            (Value::Big(b), _) | (_, Some(Kind::Primitive(Value::Big(b)))) => b.clone(),
            _ => return Err(vm.type_error("not a BigInt")),
        };
        let r = if arg(a, 0).is_undef() { 10 } else { vm.to_int(&a[0])? as u32 };
        if !(2..=36).contains(&r) {
            return Err(vm.range_error("toString() radix must be between 2 and 36"));
        }
        Ok(v.to_radix(r).into())
    });
    vm.def(p, "valueOf", 0, |_, t, _| match t.obj().map(|o| &o.data().kind) {
        Some(Kind::Primitive(v)) => Ok(v.clone()),
        _ => Ok(t.clone()),
    });
    vm.tag(p, "BigInt");
}

fn math(vm: &mut Vm) {
    let m = vm.object();
    let g = vm.global;
    g.m().props.set(Key::new("Math"), Prop::data(m.into(), WC));
    vm.tag(m, "Math");
    use std::f64::consts::*;
    for (n, v) in [("PI", PI), ("E", E), ("LN2", LN_2), ("LN10", LN_10), ("LOG2E", LOG2_E), ("LOG10E", LOG10_E), ("SQRT2", SQRT_2), ("SQRT1_2", FRAC_1_SQRT_2)] {
        vm.constant(m, n, v);
    }
    macro_rules! f1 {
        ($($n:literal $f:expr),* $(,)?) => { $(vm.def(m, $n, 1, |vm, _, a| {
            let x = match a.first() { Some(Value::Num(n)) => *n, Some(v) => vm.to_number(v)?, None => f64::NAN };
            let f: fn(f64) -> f64 = $f;
            Ok(Value::Num(f(x)))
        });)* };
    }
    f1! {
        "abs" f64::abs, "floor" f64::floor, "ceil" f64::ceil, "trunc" f64::trunc, "sqrt" f64::sqrt, "cbrt" f64::cbrt, "sin" f64::sin, "cos" f64::cos, "tan" f64::tan,
        "asin" f64::asin, "acos" f64::acos, "atan" f64::atan, "sinh" f64::sinh, "cosh" f64::cosh, "tanh" f64::tanh, "asinh" f64::asinh, "acosh" f64::acosh, "atanh" f64::atanh,
        "exp" f64::exp, "expm1" f64::exp_m1, "log" f64::ln, "log2" f64::log2, "log10" f64::log10, "log1p" f64::ln_1p,
        "sign" |x| if x == 0.0 || x.is_nan() { x } else { x.signum() }, "fround" |x| x as f32 as f64, "round" |x| if x.fract() == 0.0 || !x.is_finite() { x } else { (x + 0.5).floor() },
        "clz32" |x| (num::to_int32(x) as u32).leading_zeros() as f64,
    }
    fn fold(vm: &mut Vm, a: &[Value], init: f64, f: fn(f64, f64) -> f64) -> R {
        let mut r = init;
        for v in a {
            let x = vm.to_number(v)?;
            r = if r.is_nan() || x.is_nan() { f64::NAN } else { f(r, x) };
        }
        Ok(Value::Num(r))
    }
    vm.def(m, "max", 2, |vm, _, a| fold(vm, a, f64::NEG_INFINITY, |x, y| if x > y || (x == y && x.is_sign_positive()) { x } else { y }));
    vm.def(m, "min", 2, |vm, _, a| fold(vm, a, f64::INFINITY, |x, y| if x < y || (x == y && x.is_sign_negative()) { x } else { y }));
    vm.def(m, "hypot", 2, |vm, _, a| {
        let mut s = 0.0;
        for v in a {
            s += vm.to_number(v)?.powi(2);
        }
        Ok(Value::Num(s.sqrt()))
    });
    vm.def(m, "pow", 2, |vm, _, a| Ok(Value::Num(super::object::pow(vm.to_number(&arg(a, 0))?, vm.to_number(&arg(a, 1))?))));
    vm.def(m, "atan2", 2, |vm, _, a| Ok(Value::Num(vm.to_number(&arg(a, 0))?.atan2(vm.to_number(&arg(a, 1))?))));
    vm.def(m, "imul", 2, |vm, _, a| Ok(Value::Num(vm.to_int32(&arg(a, 0))?.wrapping_mul(vm.to_int32(&arg(a, 1))?) as f64)));
    vm.def(m, "random", 0, |vm, _, _| Ok(Value::Num(vm.next_random())));
}
impl Vm {
    /// xorshift64*.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.random;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.random = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    pub fn next_random(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}
