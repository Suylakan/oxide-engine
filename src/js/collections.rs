//! Standard library, part three: Map, Set, weak collections, Promise, Proxy,
//! Reflect and typed arrays.

use super::builtins::{arg, make_iter, rel, sort_values};
use super::object::{ta_get, ta_set};
use super::value::*;
use super::vm::{Cap, Reaction, Vm, R};

const U: Value = Value::Undefined;

fn table<'a>(vm: &mut Vm, t: &'a Value, want: u8) -> R<&'a mut Table> {
    if let Some(o) = t.obj() {
        // SAFETY of the lifetime: the table lives as long as the object behind `t`.
        let k: &'a mut Kind = unsafe { &mut *(&mut o.m().kind as *mut Kind) };
        match (k, want) {
            (Kind::Map(t), 0) | (Kind::Set(t), 1) | (Kind::WeakMap(t), 2) => return Ok(t),
            _ => {}
        }
    }
    Err(vm.type_error(format!("Method {}.prototype called on incompatible receiver {}", ["Map", "Set", "WeakMap"][want as usize], vm.brief(t))))
}

pub fn install(vm: &mut Vm) {
    maps(vm);
    promise(vm);
    proxy(vm);
    typed(vm);
}

fn maps(vm: &mut Vm) {
    fn fill(vm: &mut Vm, o: Obj, a: &[Value], adder: &str) -> R {
        let src = arg(a, 0);
        if !src.is_nullish() {
            let f = vm.get_s(o, adder)?;
            let native = matches!(f.obj().map(|f| &f.data().kind), Some(Kind::Native { .. }));
            for e in vm.iterate(&src)? {
                let (k, v) = if adder == "set" {
                    if e.obj().is_none() {
                        return Err(vm.type_error(format!("Iterator value {} is not an entry object", vm.brief(&e))));
                    }
                    (vm.get_index(&e, &Value::Num(0.0))?, vm.get_index(&e, &Value::Num(1.0))?)
                } else {
                    (e.clone(), U)
                };
                if let (true, Kind::Map(t) | Kind::Set(t)) = (native, &mut o.m().kind) { t.set(k, v) } else { vm.call(&f, &o.into(), &[k, v]).map(|_| ())? }
            }
        }
        Ok(o.into())
    }
    macro_rules! ctor {
        ($name:literal $p:ident $kind:expr, $adder:literal) => {{
            let p = vm.p.$p;
            let c = vm.ctor($name, 0, p, |vm, _, a| {
                vm.need_new($name)?;
                let p = vm.proto_for(vm.p.$p)?;
                let o = vm.heap.alloc(Some(p), $kind(Table::default()));
                fill(vm, o, a, $adder)
            });
            vm.tag(p, $name);
            (p, c)
        }};
    }
    fn for_each(vm: &mut Vm, t: &Value, a: &[Value], want: u8) -> R {
        let f = arg(a, 0);
        if !f.callable() {
            return Err(vm.type_error(format!("{} is not a function", vm.brief(&f))));
        }
        let mut i = 0;
        loop {
            let tb = table(vm, t, want)?;
            if i >= tb.entries.len() {
                return Ok(U);
            }
            if let Some((k, v)) = tb.entries[i].clone() {
                vm.call(&f, &arg(a, 1), &[if want == 1 { k.clone() } else { v }, k, t.clone()])?;
            }
            i += 1;
        }
    }
    let (p, c) = ctor!("Map" map Kind::Map, "set");
    vm.accessor(c, Key::sym_species, Some(|_, t, _| Ok(t.clone())), None, C);
    vm.def(p, "get", 1, |vm, t, a| Ok(table(vm, t, 0)?.get(&arg(a, 0)).cloned().unwrap_or(U)));
    vm.def(p, "set", 2, |vm, t, a| {
        table(vm, t, 0)?.set(arg(a, 0), arg(a, 1));
        Ok(t.clone())
    });
    vm.def(p, "has", 1, |vm, t, a| Ok(table(vm, t, 0)?.has(&arg(a, 0)).into()));
    vm.def(p, "delete", 1, |vm, t, a| Ok(table(vm, t, 0)?.delete(&arg(a, 0)).into()));
    vm.def(p, "clear", 0, |vm, t, _| {
        table(vm, t, 0)?.clear();
        Ok(U)
    });
    vm.getter(p, "size", |vm, t, _| Ok(table(vm, t, 0)?.len().into()));
    vm.def(p, "forEach", 1, |vm, t, a| for_each(vm, t, a, 0));
    vm.def(p, "keys", 0, |vm, t, _| table(vm, t, 0).map(|_| ()).map(|_| make_iter(vm, t.clone(), IterKind::Keys)));
    vm.def(p, "values", 0, |vm, t, _| table(vm, t, 0).map(|_| ()).map(|_| make_iter(vm, t.clone(), IterKind::Values)));
    let e = vm.def(p, "entries", 0, |vm, t, _| table(vm, t, 0).map(|_| ()).map(|_| make_iter(vm, t.clone(), IterKind::Entries)));
    p.m().props.set(Key::sym_iterator, Prop::data(e.into(), WC));

    let (p, c) = ctor!("Set" set Kind::Set, "add");
    vm.accessor(c, Key::sym_species, Some(|_, t, _| Ok(t.clone())), None, C);
    vm.def(p, "add", 1, |vm, t, a| {
        table(vm, t, 1)?.set(arg(a, 0), U);
        Ok(t.clone())
    });
    vm.def(p, "has", 1, |vm, t, a| Ok(table(vm, t, 1)?.has(&arg(a, 0)).into()));
    vm.def(p, "delete", 1, |vm, t, a| Ok(table(vm, t, 1)?.delete(&arg(a, 0)).into()));
    vm.def(p, "clear", 0, |vm, t, _| {
        table(vm, t, 1)?.clear();
        Ok(U)
    });
    vm.getter(p, "size", |vm, t, _| Ok(table(vm, t, 1)?.len().into()));
    vm.def(p, "forEach", 1, |vm, t, a| for_each(vm, t, a, 1));
    vm.def(p, "entries", 0, |vm, t, _| table(vm, t, 1).map(|_| ()).map(|_| make_iter(vm, t.clone(), IterKind::Entries)));
    let e = vm.def(p, "values", 0, |vm, t, _| table(vm, t, 1).map(|_| ()).map(|_| make_iter(vm, t.clone(), IterKind::Values)));
    p.m().props.set(Key::new("keys"), Prop::data(e.into(), WC));
    p.m().props.set(Key::sym_iterator, Prop::data(e.into(), WC));

    fn weak_key(vm: &mut Vm, v: &Value) -> R<()> {
        if matches!(v, Value::Obj(_) | Value::Sym(_)) { Ok(()) } else { Err(vm.type_error(format!("Invalid value used as weak map key: {}", vm.brief(v)))) }
    }
    let (p, _) = ctor!("WeakMap" weakmap Kind::WeakMap, "set");
    vm.def(p, "get", 1, |vm, t, a| Ok(table(vm, t, 2)?.get(&arg(a, 0)).cloned().unwrap_or(U)));
    vm.def(p, "set", 2, |vm, t, a| {
        weak_key(vm, &arg(a, 0))?;
        table(vm, t, 2)?.set(arg(a, 0), arg(a, 1));
        Ok(t.clone())
    });
    let (q, _) = ctor!("WeakSet" weakset Kind::WeakMap, "add");
    vm.def(q, "add", 1, |vm, t, a| {
        weak_key(vm, &arg(a, 0))?;
        table(vm, t, 2)?.set(arg(a, 0), U);
        Ok(t.clone())
    });
    for p in [p, q] {
        vm.def(p, "has", 1, |vm, t, a| Ok(table(vm, t, 2)?.has(&arg(a, 0)).into()));
        vm.def(p, "delete", 1, |vm, t, a| Ok(table(vm, t, 2)?.delete(&arg(a, 0)).into()));
    }
    let p = vm.p.weakref;
    vm.ctor("WeakRef", 1, p, |vm, _, a| {
        vm.need_new("WeakRef")?;
        let p = vm.proto_for(vm.p.weakref)?;
        Ok(vm.heap.alloc(Some(p), Kind::WeakRef(arg(a, 0))).into())
    });
    vm.def(p, "deref", 0, |_, t, _| match t.obj().map(|o| &o.data().kind) {
        Some(Kind::WeakRef(v)) => Ok(v.clone()),
        _ => Ok(U),
    });
    vm.tag(p, "WeakRef");
    let p = vm.object();
    vm.ctor("FinalizationRegistry", 1, p, |vm, _, _| {
        let p = vm.proto_for(vm.p.object)?;
        Ok(vm.heap.alloc(Some(p), Kind::Ordinary).into())
    });
    // Finalizers are optional by specification; they never run here.
    vm.def(p, "register", 2, |_, _, _| Ok(U));
    vm.def(p, "unregister", 1, |_, _, _| Ok(false.into()));
    vm.tag(p, "FinalizationRegistry");
}

// ───────────────────────── Promise ─────────────────────────

fn promise(vm: &mut Vm) {
    let p = vm.p.promise;
    let c = vm.ctor("Promise", 1, p, |vm, _, a| {
        vm.need_new("Promise")?;
        let f = arg(a, 0);
        if !f.callable() {
            return Err(vm.type_error(format!("Promise resolver {} is not a function", vm.brief(&f))));
        }
        let proto = vm.proto_for(vm.p.promise)?;
        let p = vm.promise();
        p.m().proto = Some(proto);
        let (res, rej) = vm.resolvers(p);
        if let Err(e) = vm.call(&f, &U, &[res, rej.clone()]) {
            if vm.killed {
                return Err(e);
            }
            vm.call(&rej, &U, &[e])?;
        }
        Ok(p.into())
    });
    vm.p.promise_ctor = c;
    vm.tag(p, "Promise");
    vm.accessor(c, Key::sym_species, Some(|_, t, _| Ok(t.clone())), None, C);
    /// New promise of constructor `c`, with its settling functions.
    fn capability(vm: &mut Vm, c: &Value) -> R<(Value, Cap)> {
        if c.is_undef() || c.obj() == Some(vm.p.promise_ctor) {
            let p = vm.promise();
            return Ok((p.into(), Cap::Promise(p)));
        }
        let store = vm.array(vec![U, U]);
        let ex = vm.native_with(2, vec![store.clone()], |vm, _, a| {
            if let Some(Kind::Array(v)) = vm.data_of(0).obj().map(|o| &mut o.data().kind) {
                *v = vec![arg(a, 0), arg(a, 1)];
            }
            Ok(U)
        });
        let p = vm.construct(c, &[ex], c)?;
        let v = store.obj().unwrap().array().unwrap().clone();
        if !v[0].callable() || !v[1].callable() {
            return Err(vm.type_error("Promise resolve or reject function is not callable"));
        }
        Ok((p, Cap::Custom(v[0].clone(), v[1].clone())))
    }
    vm.def(p, "then", 2, |vm, t, a| {
        let Some(o) = t.obj().filter(|o| matches!(o.kind, Kind::Promise(_))) else { return Err(vm.type_error("Promise.prototype.then called on incompatible receiver")) };
        let mut k = U;
        if o.proto != Some(vm.p.promise) || !o.props.is_empty_map() {
            k = vm.get(o, Key::constructor)?;
            if let Value::Obj(c) = k {
                k = vm.get(c, Key::sym_species)?;
            }
            if k.is_nullish() {
                k = U;
            }
        }
        let (r, cap) = capability(vm, &k)?;
        vm.react(o, Reaction::Then { ful: arg(a, 0), rej: arg(a, 1), cap });
        Ok(r)
    });
    vm.def(p, "catch", 1, |vm, t, a| {
        let f = vm.get_v(t, Key::then)?;
        vm.call(&f, t, &[U, arg(a, 0)])
    });
    vm.def(c, "resolve", 1, |vm, t, a| {
        let v = arg(a, 0);
        if t.obj() == Some(vm.p.promise_ctor) {
            return Ok(vm.to_promise(v).into());
        }
        if let Some(o) = v.obj().filter(|o| matches!(o.kind, Kind::Promise(_))) {
            if vm.get(o, Key::constructor)?.strict_eq(t) {
                return Ok(v);
            }
        }
        let (p, cap) = capability(vm, t)?;
        if let Cap::Custom(f, _) = cap {
            vm.call(&f, &U, &[v])?;
        }
        Ok(p)
    });
    vm.def(c, "reject", 1, |vm, t, a| {
        let (p, cap) = capability(vm, t)?;
        match cap {
            Cap::Promise(p) => vm.reject(p, arg(a, 0)),
            Cap::Custom(_, f) => {
                vm.call(&f, &U, &[arg(a, 0)])?;
            }
            Cap::None => {}
        }
        Ok(p)
    });
    let g = vm.global;
    vm.def(g, "queueMicrotask", 1, |vm, _, a| {
        if !arg(a, 0).callable() {
            return Err(vm.type_error("The callback provided as parameter 1 is not a function."));
        }
        vm.jobs.push_back(super::vm::Job::Call(arg(a, 0), vec![]));
        Ok(U)
    });
}

// ───────────────────────── Proxy, Reflect ─────────────────────────

fn proxy(vm: &mut Vm) {
    fn make(vm: &mut Vm, a: &[Value]) -> R<Obj> {
        let (Some(t), Some(h)) = (arg(a, 0).obj(), arg(a, 1).obj()) else { return Err(vm.type_error("Cannot create proxy with a non-object as target or handler")) };
        Ok(vm.heap.alloc(None, Kind::Proxy(Some((t, h)))))
    }
    let dummy = vm.object();
    let c = vm.ctor("Proxy", 2, dummy, |vm, _, a| {
        vm.need_new("Proxy")?;
        Ok(make(vm, a)?.into())
    });
    c.m().props.remove(Key::prototype);
    vm.def(c, "revocable", 2, |vm, _, a| {
        let p = make(vm, a)?;
        let r = vm.native_with(0, vec![p.into()], |vm, _, _| {
            vm.data_of(0).obj().unwrap().m().kind = Kind::Proxy(None);
            Ok(U)
        });
        Ok(vm.record(&[("proxy", p.into()), ("revoke", r)]))
    });
    let r = vm.object();
    let g = vm.global;
    g.m().props.set(Key::new("Reflect"), Prop::data(r.into(), WC));
    vm.tag(r, "Reflect");
    fn target(vm: &mut Vm, a: &[Value]) -> R<Obj> {
        arg(a, 0).obj().ok_or_else(|| vm.type_error("Reflect method called on non-object"))
    }
    vm.p.reflect_apply = vm.def(r, "apply", 3, |vm, _, a| {
        let l = vm.list_of_args(&arg(a, 2))?;
        vm.call(&arg(a, 0), &arg(a, 1), &l)
    });
    vm.def(r, "construct", 2, |vm, _, a| {
        let l = vm.list_of_args(&arg(a, 1))?;
        let nt = a.get(2).cloned().unwrap_or(arg(a, 0));
        if !vm.is_ctor(&nt) {
            return Err(vm.type_error(format!("{} is not a constructor", vm.brief(&nt))));
        }
        vm.construct(&arg(a, 0), &l, &nt)
    });
    vm.def(r, "get", 2, |vm, _, a| {
        let o = target(vm, a)?;
        let k = vm.to_key(&arg(a, 1))?;
        vm.get_from(o, k, &a.get(2).cloned().unwrap_or(o.into()))
    });
    vm.def(r, "set", 3, |vm, _, a| {
        let o = target(vm, a)?;
        let k = vm.to_key(&arg(a, 1))?;
        Ok(vm.set_on(o, k, arg(a, 2), &a.get(3).cloned().unwrap_or(o.into()))?.into())
    });
    vm.def(r, "has", 2, |vm, _, a| {
        let o = target(vm, a)?;
        let k = vm.to_key(&arg(a, 1))?;
        Ok(vm.has(o, k)?.into())
    });
    vm.def(r, "deleteProperty", 2, |vm, _, a| {
        let o = target(vm, a)?;
        let k = vm.to_key(&arg(a, 1))?;
        Ok(vm.delete(o, k)?.into())
    });
    vm.def(r, "ownKeys", 1, |vm, _, a| {
        let o = target(vm, a)?;
        let k = vm.own_keys(o)?.into_iter().map(Key::to_value).collect();
        Ok(vm.array(k))
    });
    vm.def(r, "getPrototypeOf", 1, |vm, _, a| {
        let o = target(vm, a)?;
        Ok(vm.get_proto(o)?.into())
    });
    vm.def(r, "setPrototypeOf", 2, |vm, _, a| {
        let o = target(vm, a)?;
        Ok(vm.set_proto(o, arg(a, 1).obj())?.into())
    });
    vm.def(r, "defineProperty", 3, |vm, _, a| {
        let o = target(vm, a)?;
        let k = vm.to_key(&arg(a, 1))?;
        let Some(d) = arg(a, 2).obj() else { return Err(vm.type_error("Property description must be an object")) };
        let old = vm.get_own(o, k)?;
        let p = vm.to_prop(d, old)?;
        Ok(vm.define_own(o, k, p)?.into())
    });
    vm.def(r, "getOwnPropertyDescriptor", 2, |vm, _, a| {
        let o = target(vm, a)?;
        let k = vm.to_key(&arg(a, 1))?;
        Ok(match vm.get_own(o, k)? {
            Some(p) => vm.from_prop(&p),
            None => U,
        })
    });
    vm.def(r, "isExtensible", 1, |vm, _, a| Ok((target(vm, a)?.flags & NOT_EXTENSIBLE == 0).into()));
    vm.def(r, "preventExtensions", 1, |vm, _, a| {
        target(vm, a)?.m().flags |= NOT_EXTENSIBLE;
        Ok(true.into())
    });
}

// ───────────────────────── typed arrays ─────────────────────────

impl Vm {
    pub fn buffer(&mut self, b: Vec<u8>) -> Obj {
        self.heap.alloc(Some(self.p.buffer), Kind::Buffer(b))
    }
    pub fn typed(&mut self, ty: TA, b: Vec<u8>) -> Value {
        let len = b.len() / ty.size();
        let buf = self.buffer(b);
        let i = TA::ALL.iter().position(|t| t.0 == ty).unwrap();
        self.heap.alloc(Some(self.p.typed[i]), Kind::Typed { ty, buf, off: 0, len }).into()
    }
    /// Bytes of a buffer or a view of one.
    pub fn bytes_of(&self, v: &Value) -> Option<Vec<u8>> {
        match &v.obj()?.kind {
            Kind::Buffer(b) => Some(b.clone()),
            Kind::Typed { ty, buf, off, len } => buf.bytes().and_then(|b| b.get(*off..off + len * ty.size())).map(<[u8]>::to_vec),
            Kind::DataView { buf, off, len } => buf.bytes().and_then(|b| b.get(*off..off + len)).map(<[u8]>::to_vec),
            _ => None,
        }
    }
}
impl Obj {
    pub fn bytes(&self) -> Option<&Vec<u8>> {
        if let Kind::Buffer(b) = &self.kind { Some(b) } else { None }
    }
}
impl PropMap {
    fn is_empty_map(&self) -> bool {
        self.len() == 0
    }
}

struct TView {
    ty: TA,
    buf: Obj,
    off: usize,
    len: usize,
}
fn view(vm: &mut Vm, t: &Value) -> R<TView> {
    match t.obj().map(|o| &o.data().kind) {
        Some(Kind::Typed { ty, buf, off, len }) => Ok(TView { ty: *ty, buf: *buf, off: *off, len: *len }),
        _ => Err(vm.type_error("this is not a typed array.")),
    }
}
impl TView {
    fn get(&self, i: usize) -> Value {
        let at = self.off + i * self.ty.size();
        self.buf.bytes().filter(|b| at + self.ty.size() <= b.len()).map_or(U, |b| ta_get(b, self.ty, at))
    }
    fn set(&self, vm: &mut Vm, i: usize, v: &Value) -> R<()> {
        let v = if matches!(self.ty, TA::I64 | TA::U64) { vm.to_numeric(v)? } else { Value::Num(vm.to_number(v)?) };
        let at = self.off + i * self.ty.size();
        if let Kind::Buffer(b) = &mut self.buf.m().kind {
            if i < self.len && at + self.ty.size() <= b.len() {
                ta_set(b, self.ty, at, &v);
            }
        }
        Ok(())
    }
    fn all(&self, vm: &mut Vm) -> R<Vec<Value>> {
        vm.reserve(self.len * size_of::<Value>())?;
        Ok((0..self.len).map(|i| self.get(i)).collect())
    }
    fn make(&self, vm: &mut Vm, items: &[Value]) -> R {
        let mut b = vm.zeros(items.len() * self.ty.size())?;
        for (i, v) in items.iter().enumerate() {
            let v = if matches!(self.ty, TA::I64 | TA::U64) { vm.to_numeric(v)? } else { Value::Num(vm.to_number(v)?) };
            ta_set(&mut b, self.ty, i * self.ty.size(), &v);
        }
        Ok(vm.typed(self.ty, b))
    }
}

impl Vm {
    /// Empty bytes for a buffer. The computer may have less left than it seemed.
    fn zeros(&mut self, n: usize) -> R<Vec<u8>> {
        self.reserve(n)?;
        if n < 1 << 20 {
            return Ok(vec![0; n]);
        }
        let l = std::alloc::Layout::array::<u8>(n).unwrap();
        // SAFETY: the size is not zero, and a vector of `n` bytes has the same layout.
        unsafe {
            let p = std::alloc::alloc_zeroed(l);
            if p.is_null() { Err(self.range_error("Array buffer allocation failed")) } else { Ok(Vec::from_raw_parts(p, n, n)) }
        }
    }
    fn copied(&mut self, b: &[u8]) -> R<Vec<u8>> {
        self.reserve(b.len())?;
        let mut v = vec![];
        if v.try_reserve_exact(b.len()).is_err() {
            return Err(self.range_error("Array buffer allocation failed"));
        }
        v.extend_from_slice(b);
        Ok(v)
    }
}

fn typed(vm: &mut Vm) {
    let p = vm.p.buffer;
    let c = vm.ctor("ArrayBuffer", 1, p, |vm, _, a| {
        vm.need_new("ArrayBuffer")?;
        let n = vm.to_int(&arg(a, 0))?;
        if !(0.0..=2e9).contains(&n) {
            return Err(vm.range_error("Array buffer allocation failed"));
        }
        let b = vm.zeros(n as usize)?;
        Ok(vm.buffer(b).into())
    });
    vm.def(c, "isView", 1, |_, _, a| Ok(arg(a, 0).obj().is_some_and(|o| matches!(o.kind, Kind::Typed { .. } | Kind::DataView { .. })).into()));
    vm.getter(p, "byteLength", |_, t, _| Ok(t.obj().and_then(|o| o.bytes().map(|b| b.len())).unwrap_or(0).into()));
    vm.def(p, "slice", 2, |vm, t, a| {
        let size = |t: &Value| t.obj().and_then(|o| o.bytes().map(|b| b.len()));
        let Some(n) = size(t) else { return Err(vm.type_error("not an ArrayBuffer")) };
        let st = rel(vm, &arg(a, 0), n, 0)?;
        let e = rel(vm, &arg(a, 1), n, n)?.max(st);
        // Turning the arguments into numbers may have changed it.
        let e = e.min(size(t).unwrap_or(0)).max(st);
        let o = t.obj().unwrap();
        let b = vm.copied(o.bytes().and_then(|b| b.get(st..e)).unwrap_or(&[]))?;
        Ok(vm.buffer(b).into())
    });
    vm.tag(p, "ArrayBuffer");
    let sp = vm.object();
    vm.ctor("SharedArrayBuffer", 1, sp, |vm, _, a| {
        let n = vm.to_int(&arg(a, 0))?.clamp(0.0, 2e9);
        let b = vm.zeros(n as usize)?;
        Ok(vm.buffer(b).into())
    });

    let b = vm.p.typed_base;
    let base = vm.ctor("TypedArray", 0, b, |vm, _, _| Err(vm.type_error("Abstract class TypedArray not directly constructable")));
    let g = vm.global;
    g.m().props.remove(Key::new("TypedArray"));
    macro_rules! classes {
        ($($i:literal $ty:ident)*) => { $({
            let p = vm.heap.alloc(Some(b), Kind::Ordinary);
            vm.p.typed[$i] = p;
            let c = vm.ctor(TA::ALL[$i].1, 3, p, |vm, _, a| new_typed(vm, a, TA::$ty, $i));
            c.m().proto = Some(base);
            vm.constant(c, "BYTES_PER_ELEMENT", TA::$ty.size());
            vm.constant(p, "BYTES_PER_ELEMENT", TA::$ty.size());
        })* };
    }
    classes! { 0 I8 1 U8 2 U8C 3 I16 4 U16 5 I32 6 U32 7 F32 8 F64 9 I64 10 U64 }
    fn new_typed(vm: &mut Vm, a: &[Value], ty: TA, i: usize) -> R {
        vm.need_new(TA::ALL[i].1)?;
        let proto = vm.proto_for(vm.p.typed[i])?;
        let src = arg(a, 0);
        let sz = ty.size();
        let r = match src.obj() {
            None => {
                let n = vm.to_int(&src)?;
                if !(0.0..=2e9 / sz as f64).contains(&n) {
                    return Err(vm.range_error(format!("Invalid typed array length: {n}")));
                }
                let b = vm.zeros(n as usize * sz)?;
                vm.typed(ty, b)
            }
            Some(o) if matches!(o.kind, Kind::Buffer(_)) => {
                let total = o.bytes().unwrap().len();
                let off = vm.to_int(&arg(a, 1))? as usize;
                if off % sz != 0 {
                    return Err(vm.range_error(format!("start offset of {} should be a multiple of {sz}", TA::ALL[i].1)));
                }
                let len = if arg(a, 2).is_undef() {
                    if off > total || (total - off) % sz != 0 {
                        return Err(vm.range_error(format!("byte length of {} should be a multiple of {sz}", TA::ALL[i].1)));
                    }
                    (total - off) / sz
                } else {
                    vm.to_int(&a[2])?.max(0.0) as usize
                };
                if off + len * sz > total {
                    return Err(vm.range_error(format!("Invalid typed array length: {len}")));
                }
                vm.heap.alloc(None, Kind::Typed { ty, buf: o, off, len }).into()
            }
            Some(o) => {
                let items = if let Kind::Typed { .. } = o.kind {
                    let v = view(vm, &src)?;
                    if v.ty == ty {
                        let n = v.len * ty.size();
                        let b = vm.copied(v.buf.bytes().and_then(|b| b.get(v.off..v.off + n)).unwrap_or(&[]))?;
                        let r = vm.typed(ty, b);
                        r.obj().unwrap().m().proto = Some(proto);
                        return Ok(r);
                    }
                    v.all(vm)?
                } else if vm.get(o, Key::sym_iterator)?.is_nullish() {
                    vm.list_of(&src)?
                } else {
                    vm.iterate(&src)?
                };
                TView { ty, buf: o, off: 0, len: 0 }.make(vm, &items)?
            }
        };
        r.obj().unwrap().m().proto = Some(proto);
        Ok(r)
    }
    vm.def(base, "from", 1, |vm, t, a| {
        let f = vm.get(vm.p.array, Key::constructor)?;
        let from = vm.get_v(&f, Key::k_from)?;
        let l = vm.call(&from, &f, a)?;
        vm.construct(t, &[l], t)
    });
    vm.def(base, "of", 0, |vm, t, a| {
        let l = vm.array(a.to_vec());
        vm.construct(t, &[l], t)
    });
    vm.getter(b, "length", |vm, t, _| Ok(view(vm, t)?.len.into()));
    vm.getter(b, "byteLength", |vm, t, _| {
        let v = view(vm, t)?;
        Ok((v.len * v.ty.size()).into())
    });
    vm.getter(b, "byteOffset", |vm, t, _| Ok(view(vm, t)?.off.into()));
    vm.getter(b, "buffer", |vm, t, _| Ok(view(vm, t)?.buf.into()));
    vm.accessor(
        b,
        Key::sym_to_string_tag,
        Some(|_, t, _| {
            Ok(match t.obj().map(|o| &o.data().kind) {
                Some(Kind::Typed { ty, .. }) => TA::ALL.iter().find(|x| x.0 == *ty).unwrap().1.into(),
                _ => U,
            })
        }),
        None,
        C,
    );
    vm.def(b, "set", 1, |vm, t, a| {
        let v = view(vm, t)?;
        let src = arg(a, 0);
        let off = vm.to_int(&arg(a, 1))? as usize;
        // Same element type: copy bytes directly.
        if let Some(Kind::Typed { ty, len, .. }) = src.obj().map(|o| &o.data().kind) {
            if *ty == v.ty {
                if off + len > v.len {
                    return Err(vm.range_error("offset is out of bounds"));
                }
                let bytes = vm.bytes_of(&src).unwrap_or_default();
                let at = v.off + off * v.ty.size();
                if let Kind::Buffer(b) = &mut v.buf.m().kind {
                    b[at..at + bytes.len()].copy_from_slice(&bytes);
                }
                return Ok(U);
            }
        }
        let items = if let Some(Kind::Typed { .. }) = src.obj().map(|o| &o.data().kind) { view(vm, &src)?.all(vm)? } else { let o = vm.to_object(&src)?; vm.list_of(&o.into())? };
        if off + items.len() > v.len {
            return Err(vm.range_error("offset is out of bounds"));
        }
        for (i, x) in items.iter().enumerate() {
            v.set(vm, off + i, x)?;
        }
        Ok(U)
    });
    vm.def(b, "subarray", 2, |vm, t, a| {
        let v = view(vm, t)?;
        let st = rel(vm, &arg(a, 0), v.len, 0)?;
        let e = rel(vm, &arg(a, 1), v.len, v.len)?.max(st);
        let p = t.obj().unwrap().proto;
        Ok(vm.heap.alloc(p, Kind::Typed { ty: v.ty, buf: v.buf, off: v.off + st * v.ty.size(), len: e - st }).into())
    });
    vm.def(b, "slice", 2, |vm, t, a| {
        let v = view(vm, t)?;
        let st = rel(vm, &arg(a, 0), v.len, 0)?;
        let e = rel(vm, &arg(a, 1), v.len, v.len)?.max(st);
        let bytes = vm.bytes_of(t).unwrap_or_default();
        Ok(vm.typed(v.ty, bytes[st * v.ty.size()..e * v.ty.size()].to_vec()))
    });
    vm.def(b, "fill", 1, |vm, t, a| {
        let v = view(vm, t)?;
        let x = if matches!(v.ty, TA::I64 | TA::U64) { vm.to_numeric(&arg(a, 0))? } else { Value::Num(vm.to_number(&arg(a, 0))?) };
        let (st, end) = (rel(vm, &arg(a, 1), v.len, 0)?, rel(vm, &arg(a, 2), v.len, v.len)?);
        let (z, mut one) = (v.ty.size(), [0u8; 8]);
        ta_set(&mut one, v.ty, 0, &x);
        if let Kind::Buffer(b) = &mut v.buf.m().kind {
            let to = (v.off + end * z).min(b.len());
            let part = b.get_mut(v.off + st * z..to).unwrap_or_default();
            part.chunks_exact_mut(z).for_each(|c| c.copy_from_slice(&one[..z]));
        }
        Ok(t.clone())
    });
    fn each(vm: &mut Vm, t: &Value, a: &[Value]) -> R<Vec<(Value, Value)>> {
        let v = view(vm, t)?;
        vm.reserve(v.len * size_of::<(Value, Value)>())?;
        let mut out = Vec::with_capacity(v.len);
        for i in 0..v.len {
            let x = v.get(i);
            let r = vm.call(&arg(a, 0), &arg(a, 1), &[x.clone(), Value::from(i), t.clone()])?;
            out.push((x, r));
        }
        Ok(out)
    }
    vm.def(b, "map", 1, |vm, t, a| {
        let r: Vec<Value> = each(vm, t, a)?.into_iter().map(|x| x.1).collect();
        view(vm, t)?.make(vm, &r)
    });
    vm.def(b, "filter", 1, |vm, t, a| {
        let r: Vec<Value> = each(vm, t, a)?.into_iter().filter(|x| x.1.truthy()).map(|x| x.0).collect();
        view(vm, t)?.make(vm, &r)
    });
    vm.def(b, "sort", 1, |vm, t, a| {
        let v = view(vm, t)?;
        let mut items = v.all(vm)?;
        if arg(a, 0).is_undef() {
            items.sort_by(|x, y| match (x, y) {
                (Value::Num(x), Value::Num(y)) => x.partial_cmp(y).unwrap_or(x.is_nan().cmp(&y.is_nan())),
                (Value::Big(x), Value::Big(y)) => x.cmp(y),
                _ => std::cmp::Ordering::Equal,
            });
        } else {
            items = sort_values(vm, items, &a[0])?;
        }
        for (i, x) in items.iter().enumerate() {
            v.set(vm, i, x)?;
        }
        Ok(t.clone())
    });
    // The remaining methods are generic over array-likes.
    let ap = vm.p.array;
    for n in ["forEach", "some", "every", "find", "findIndex", "findLast", "findLastIndex", "reduce", "reduceRight", "indexOf", "lastIndexOf", "includes", "join", "reverse", "keys", "entries", "values", "at", "copyWithin", "toString"] {
        let p = ap.props.get(Key::new(n)).unwrap().clone();
        b.m().props.set(Key::new(n), p);
    }
    let v = vm.p.array_values;
    b.m().props.set(Key::sym_iterator, Prop::data(v.into(), WC));

    let p = vm.p.dataview;
    vm.ctor("DataView", 1, p, |vm, _, a| {
        vm.need_new("DataView")?;
        let Some(b) = arg(a, 0).obj().filter(|o| o.bytes().is_some()) else { return Err(vm.type_error("First argument to DataView constructor must be an ArrayBuffer")) };
        let total = b.bytes().unwrap().len();
        let off = vm.to_int(&arg(a, 1))? as usize;
        let len = if arg(a, 2).is_undef() { total.saturating_sub(off) } else { vm.to_int(&a[2])? as usize };
        if off + len > total {
            return Err(vm.range_error("Invalid DataView length"));
        }
        let p = vm.proto_for(vm.p.dataview)?;
        Ok(vm.heap.alloc(Some(p), Kind::DataView { buf: b, off, len }).into())
    });
    vm.tag(p, "DataView");
    fn dv(vm: &mut Vm, t: &Value) -> R<(Obj, usize, usize)> {
        match t.obj().map(|o| &o.data().kind) {
            Some(Kind::DataView { buf, off, len }) => Ok((*buf, *off, *len)),
            _ => Err(vm.type_error("not a DataView")),
        }
    }
    vm.getter(p, "buffer", |vm, t, _| Ok(dv(vm, t)?.0.into()));
    vm.getter(p, "byteOffset", |vm, t, _| Ok(dv(vm, t)?.1.into()));
    vm.getter(p, "byteLength", |vm, t, _| Ok(dv(vm, t)?.2.into()));
    fn access(vm: &mut Vm, t: &Value, a: &[Value], ty: TA, set: bool) -> R {
        let (buf, off, len) = dv(vm, t)?;
        let i = vm.to_int(&arg(a, 0))?;
        let n = ty.size();
        if i < 0.0 || i as usize + n > len {
            return Err(vm.range_error("Offset is outside the bounds of the DataView"));
        }
        let at = off + i as usize;
        let little = arg(a, 1 + set as usize).truthy();
        let mut tmp = [0u8; 8];
        if set {
            let v = if matches!(ty, TA::I64 | TA::U64) { vm.to_numeric(&arg(a, 1))? } else { Value::Num(vm.to_number(&arg(a, 1))?) };
            ta_set(&mut tmp, ty, 0, &v);
            if !little {
                tmp[..n].reverse();
            }
            if let Kind::Buffer(b) = &mut buf.m().kind {
                b[at..at + n].copy_from_slice(&tmp[..n]);
            }
            return Ok(U);
        }
        tmp[..n].copy_from_slice(&buf.bytes().unwrap()[at..at + n]);
        if !little {
            tmp[..n].reverse();
        }
        Ok(ta_get(&tmp, ty, 0))
    }
    macro_rules! acc { ($($n:literal $s:literal $ty:ident)*) => { $(
        vm.def(p, $n, 1, |vm, t, a| access(vm, t, a, TA::$ty, false));
        vm.def(p, $s, 2, |vm, t, a| access(vm, t, a, TA::$ty, true));
    )* }; }
    acc! { "getInt8" "setInt8" I8 "getUint8" "setUint8" U8 "getInt16" "setInt16" I16 "getUint16" "setUint16" U16 "getInt32" "setInt32" I32 "getUint32" "setUint32" U32
    "getFloat32" "setFloat32" F32 "getFloat64" "setFloat64" F64 "getBigInt64" "setBigInt64" I64 "getBigUint64" "setBigUint64" U64 }
}
