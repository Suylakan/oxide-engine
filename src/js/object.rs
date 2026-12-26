//! Property access, conversions and operators.

use std::rc::Rc;

use super::big::Big;
use super::num;
use super::value::*;
use super::vm::{is_private, Vm, R};

pub fn ta_get(b: &[u8], ty: TA, at: usize) -> Value {
    macro_rules! rd { ($t:ty) => { <$t>::from_le_bytes(b[at..at + std::mem::size_of::<$t>()].try_into().unwrap()) }; }
    match ty {
        TA::I8 => Value::Num(b[at] as i8 as f64),
        TA::U8 | TA::U8C => Value::Num(b[at] as f64),
        TA::I16 => Value::Num(rd!(i16) as f64),
        TA::U16 => Value::Num(rd!(u16) as f64),
        TA::I32 => Value::Num(rd!(i32) as f64),
        TA::U32 => Value::Num(rd!(u32) as f64),
        TA::F32 => Value::Num(rd!(f32) as f64),
        TA::F64 => Value::Num(rd!(f64)),
        TA::I64 => Value::Big(Rc::new(rd!(i64).into())),
        TA::U64 => Value::Big(Rc::new(rd!(u64).into())),
    }
}
/// `v` must already be numeric.
pub fn ta_set(b: &mut [u8], ty: TA, at: usize, v: &Value) {
    let (n, big) = match v {
        Value::Num(n) => (*n, 0),
        Value::Big(b) => (0.0, b.low64()),
        _ => (f64::NAN, 0),
    };
    let i = num::to_int32(n);
    macro_rules! wr { ($v:expr) => {{ let x = $v.to_le_bytes(); b[at..at + x.len()].copy_from_slice(&x) }}; }
    match ty {
        TA::I8 | TA::U8 => b[at] = i as u8,
        TA::U8C => b[at] = n.clamp(0.0, 255.0).round_ties_even() as u8,
        TA::I16 | TA::U16 => wr!(i as u16),
        TA::I32 | TA::U32 => wr!(i),
        TA::F32 => wr!(n as f32),
        TA::F64 => wr!(n),
        TA::I64 | TA::U64 => wr!(big),
    }
}

/// Own property answered without a stored `Prop`.
enum Own {
    No,
    Val(Value, u8),
    Prop(Prop),
}

impl Obj {
    /// A data property of plain objects along the prototype chain.
    #[inline(always)]
    pub fn plain(self, k: Key) -> Option<Value> {
        let mut x = self;
        while let Kind::Ordinary | Kind::Error = x.kind {
            if let Some(p) = x.data().props.get(k) {
                return if let Slot::V(v) = &p.slot { Some(v.clone()) } else { None };
            }
            x = x.proto?;
        }
        None
    }
}

impl Vm {
    // ── functions' lazy properties ──

    /// Creates a function's `length`, `name` and `prototype`.
    pub fn materialize(&mut self, o: Obj) {
        if o.flags & MATERIALIZED != 0 {
            return;
        }
        o.m().flags |= MATERIALIZED;
        let (name, len, proto) = match &o.kind {
            Kind::Function(c) => {
                let f = &c.proto.func;
                let parent = match (f.flags.generator, f.flags.is_async) {
                    (true, true) => Some(self.p.async_generator),
                    (true, false) => Some(self.p.generator),
                    _ if f.flags.arrow || f.flags.method || f.flags.is_async => None,
                    _ => Some(self.p.object),
                };
                (c.name.unwrap_or(f.name), f.length as f64, parent.map(|p| (p, !f.flags.generator)))
            }
            Kind::Native { name, len, .. } => (*name, *len as f64, None),
            Kind::Bound { target, args, .. } => {
                let t = *target;
                let n = args.len() as f64;
                self.materialize(t);
                let g = |k| match t.props.get(k) {
                    Some(Prop { slot: Slot::V(v), .. }) => v.clone(),
                    _ => Value::Undefined,
                };
                let l = if let Value::Num(l) = g(Key::length) { (l - n).max(0.0) } else { 0.0 };
                let name = if let Value::Str(s) = g(Key::name) { Key::new(&format!("bound {s}")) } else { Key::empty };
                (name, l, None)
            }
            _ => return,
        };
        let text = if name.is_symbol() { Value::from(format!("[{name}]")) } else { Value::Str(name.to_js()) };
        let proto = proto.map(|(p, ctor)| {
            let x = self.heap.alloc(Some(p), Kind::Ordinary);
            if ctor {
                x.m().props.set(Key::constructor, Prop::data(o.into(), WC));
            }
            x
        });
        let p = &mut o.m().props;
        for (k, v, f) in [(Key::length, Some(Value::Num(len)), C), (Key::name, Some(text), C), (Key::prototype, proto.map(Value::Obj), W)] {
            if let (Some(v), None) = (v, p.get(k)) {
                p.set(k, Prop::data(v, f));
            }
        }
    }

    // ── get ──

    fn own(&mut self, o: Obj, k: Key) -> R<Own> {
        match &o.kind {
            Kind::Ordinary => {}
            Kind::Array(a) | Kind::Arguments(a) => {
                if let Some(i) = k.as_index() {
                    return Ok(match a.get(i as usize) {
                        None | Some(Value::Empty) => Own::No,
                        Some(v) => Own::Val(v.clone(), if o.flags & FROZEN != 0 { E } else { WEC }),
                    });
                }
                if k == Key::length && matches!(o.kind, Kind::Array(_)) {
                    return Ok(Own::Val(Value::from(a.len()), if o.flags & FROZEN != 0 { 0 } else { W }));
                }
            }
            Kind::Function(_) | Kind::Native { .. } | Kind::Bound { .. } => {
                if o.flags & MATERIALIZED == 0 && matches!(k, Key::name | Key::length | Key::prototype) {
                    self.materialize(o);
                }
            }
            Kind::Primitive(Value::Str(s)) => {
                if let Some(i) = k.as_index() {
                    if (i as usize) < s.len() {
                        return Ok(Own::Val(Value::Str(Key::char_str(s.at(i as usize))), E));
                    }
                } else if k == Key::length {
                    return Ok(Own::Val(Value::from(s.len()), 0));
                }
            }
            Kind::Typed { ty, buf, off, len } => {
                if let Some(i) = k.as_index() {
                    let Kind::Buffer(b) = &buf.kind else { return Ok(Own::No) };
                    let at = off + i as usize * ty.size();
                    return Ok(if (i as usize) < *len && at + ty.size() <= b.len() { Own::Val(ta_get(b, *ty, at), WEC) } else { Own::No });
                }
            }
            Kind::Namespace(m) => {
                if let Some((e, i)) = m.get(&k) {
                    let v = e.d().vars[*i as usize].clone();
                    if let Value::Empty = v {
                        return Err(self.error(self.p.reference_error, &format!("Cannot access '{k}' before initialization")));
                    }
                    // Exported imports hold the source namespace; reading goes through it.
                    return Ok(Own::Val(v, W | E));
                }
            }
            Kind::Host(h) => {
                let (h, f) = (*h, self.hooks.get);
                if let Some(v) = f(self, o, h, k)? {
                    return Ok(Own::Val(v, WEC));
                }
            }
            _ => {}
        }
        Ok(o.props.get(k).map_or(Own::No, |p| Own::Prop(p.clone())))
    }

    pub fn get(&mut self, o: Obj, k: Key) -> R {
        // Plain data on the prototype chain needs no receiver.
        let mut x = o;
        while let Kind::Ordinary | Kind::Error = x.kind {
            if let Some(p) = x.props.get(k) {
                if let Slot::V(v) = &p.slot {
                    return Ok(v.clone());
                }
                break;
            }
            match x.proto {
                Some(p) => x = p,
                None => return Ok(Value::Undefined),
            }
        }
        self.get_from(x, k, &Value::Obj(o))
    }
    pub fn get_from(&mut self, mut o: Obj, k: Key, recv: &Value) -> R {
        loop {
            if let Kind::Proxy(p) = &o.kind {
                let Some((t, h)) = *p else { return Err(self.type_error(format!("Cannot perform 'get' on a proxy that has been revoked"))) };
                match self.trap(h, Key::k_get)? {
                    Some(f) => return self.call(&f, &h.into(), &[t.into(), k.to_value(), recv.clone()]),
                    None => {
                        o = t;
                        continue;
                    }
                }
            }
            let slot = match &o.kind {
                Kind::Ordinary => o.props.get(k).map(|p| p.slot.clone()),
                _ => match self.own(o, k)? {
                    Own::No => None,
                    Own::Val(v, _) => return Ok(v),
                    Own::Prop(p) => Some(p.slot),
                },
            };
            match slot {
                Some(Slot::V(v)) => return Ok(v),
                Some(Slot::A(a)) => return if a.0.is_undef() { Ok(Value::Undefined) } else { self.call(&a.0, recv, &[]) },
                None => {}
            }
            match o.proto {
                Some(p) => o = p,
                None => return Ok(Value::Undefined),
            }
        }
    }
    /// Property of any value, as `v.k`.
    pub fn get_v(&mut self, v: &Value, k: Key) -> R {
        let p = match v {
            Value::Obj(o) => return self.get(*o, k),
            Value::Str(s) => {
                if k == Key::length {
                    return Ok(Value::from(s.len()));
                }
                if let Some(i) = k.as_index() {
                    return Ok(if (i as usize) < s.len() { Value::Str(Key::char_str(s.at(i as usize))) } else { Value::Undefined });
                }
                self.p.string
            }
            Value::Num(_) => self.p.number,
            Value::Bool(_) => self.p.boolean,
            Value::Sym(_) => self.p.symbol,
            Value::Big(_) => self.p.bigint,
            _ => return Err(self.type_error(format!("Cannot read properties of {} (reading '{k}')", self.brief(v)))),
        };
        self.get_from(p, k, v)
    }
    pub fn get_index(&mut self, o: &Value, k: &Value) -> R {
        if let Value::Num(n) = k {
            let i = *n as usize;
            if i as f64 == *n {
                match o {
                    Value::Obj(x) => match &x.kind {
                        Kind::Array(a) | Kind::Arguments(a) => {
                            if let Some(v) = a.get(i) {
                                if !matches!(v, Value::Empty) {
                                    return Ok(v.clone());
                                }
                            }
                        }
                        Kind::Typed { ty, buf, off, len } => {
                            if let Kind::Buffer(b) = &buf.kind {
                                let at = off + i * ty.size();
                                return Ok(if i < *len && at + ty.size() <= b.len() { ta_get(b, *ty, at) } else { Value::Undefined });
                            }
                        }
                        _ => {}
                    },
                    Value::Str(s) if i < s.len() => return Ok(Value::Str(Key::char_str(s.at(i)))),
                    _ => {}
                }
            }
        }
        if o.is_nullish() {
            let k = self.brief(k);
            return Err(self.type_error(format!("Cannot read properties of {} (reading '{k}')", self.brief(o))));
        }
        let k = self.to_key(k)?;
        self.get_v(o, k)
    }
    pub fn get_s(&mut self, o: Obj, k: &str) -> R {
        self.get(o, Key::new(k))
    }
    /// Method lookup that treats null and undefined as absent.
    pub fn method_of(&mut self, v: &Value, k: Key) -> R<Option<Value>> {
        let f = self.get_v(v, k)?;
        if f.is_nullish() {
            return Ok(None);
        }
        if !f.callable() {
            return Err(self.type_error(format!("{} is not a function", self.brief(&f))));
        }
        Ok(Some(f))
    }
    pub fn trap(&mut self, h: Obj, k: Key) -> R<Option<Value>> {
        self.method_of(&h.into(), k)
    }
    fn proxy(&mut self, o: Obj) -> R<Option<(Obj, Obj)>> {
        match &o.kind {
            Kind::Proxy(None) => Err(self.type_error("Cannot perform operation on a revoked proxy")),
            // Without a trap the operation goes on to the target, which may be one more proxy.
            Kind::Proxy(p) => {
                let p = *p;
                self.check_stack().map(|_| p)
            }
            _ => Ok(None),
        }
    }

    // ── set ──

    /// `o.k = v` for any base; failures throw in strict code only.
    pub fn put_v(&mut self, o: &Value, k: Key, v: &Value, strict: bool) -> R<()> {
        let ok = match o {
            Value::Obj(x) => {
                if let Kind::Ordinary = x.kind {
                    if let Some(Prop { slot: Slot::V(s), flags, .. }) = x.m().props.get_mut(k) {
                        if *flags & W != 0 {
                            *s = v.clone();
                            return Ok(());
                        }
                    }
                }
                self.set_on(*x, k, v.clone(), o)?
            }
            Value::Undefined | Value::Null | Value::Empty => return Err(self.type_error(format!("Cannot set properties of {} (setting '{k}')", self.brief(o)))),
            _ => {
                let p = self.to_object(o)?;
                match p.proto {
                    Some(p) => self.set_on(p, k, v.clone(), o)?,
                    None => false,
                }
            }
        };
        if !ok && strict {
            return Err(self.type_error(format!("Cannot assign to read only property '{k}' of object '{}'", self.brief(o))));
        }
        Ok(())
    }
    pub fn set(&mut self, o: Obj, k: Key, v: Value) -> R<()> {
        self.put_v(&o.into(), k, &v, true)
    }
    pub fn set_s(&mut self, o: Obj, k: &str, v: impl Into<Value>) {
        o.m().props.set(Key::new(k), Prop::data(v.into(), WEC));
    }

    /// OrdinarySet: looks `k` up from `start`, writes to `recv`.
    pub fn set_on(&mut self, start: Obj, k: Key, v: Value, recv: &Value) -> R<bool> {
        let mut o = start;
        loop {
            if let Some((t, h)) = self.proxy(o)? {
                match self.trap(h, Key::k_set)? {
                    Some(f) => return Ok(self.call(&f, &h.into(), &[t.into(), k.to_value(), v, recv.clone()])?.truthy()),
                    None => {
                        // Writes through a transparent proxy land on its target.
                        let r = if recv.obj() == Some(o) { t.into() } else { recv.clone() };
                        return self.set_on(t, k, v, &r);
                    }
                }
            }
            if let (Kind::Host(h), true) = (&o.kind, recv.obj() == Some(o)) {
                let (h, f) = (*h, self.hooks.set);
                if f(self, o, h, k, &v)? {
                    return Ok(true);
                }
            }
            if recv.obj() == Some(o) {
                if let Some(done) = self.set_exotic(o, k, &v)? {
                    return Ok(done);
                }
            }
            let own = if let Kind::Ordinary = o.kind { o.props.get(k).map_or(Own::No, |p| Own::Prop(p.clone())) } else { self.own(o, k)? };
            match own {
                Own::Prop(Prop { slot: Slot::A(a), .. }) => {
                    if a.1.is_undef() {
                        return Ok(false);
                    }
                    self.call(&a.1, recv, &[v])?;
                    return Ok(true);
                }
                Own::Prop(Prop { flags, .. }) | Own::Val(_, flags) => {
                    if flags & W == 0 {
                        return Ok(false);
                    }
                    if recv.obj() == Some(o) {
                        if let Some(Prop { slot: Slot::V(s), .. }) = o.m().props.get_mut(k) {
                            *s = v;
                            return Ok(true);
                        }
                    }
                    break;
                }
                Own::No => {}
            }
            match o.proto {
                Some(p) => o = p,
                None => break,
            }
        }
        let Some(r) = recv.obj() else { return Ok(false) };
        if let Some((t, h)) = self.proxy(r)? {
            // `Reflect.set` with a proxy receiver defines through the proxy.
            if self.trap(h, Key::define_property)?.is_none() {
                return self.set_on(t, k, v, &t.into());
            }
        }
        if let Some(p) = r.m().props.get_mut(k) {
            return Ok(match &mut p.slot {
                Slot::V(s) if p.flags & W != 0 => {
                    *s = v;
                    true
                }
                _ => false,
            });
        }
        self.define_own(r, k, Prop::data(v, WEC))
    }

    /// Array elements and length, typed array elements. `None` when the ordinary path applies.
    fn set_exotic(&mut self, o: Obj, k: Key, v: &Value) -> R<Option<bool>> {
        match &mut o.m().kind {
            Kind::Array(a) | Kind::Arguments(a) => {
                if let Some(i) = k.as_index() {
                    let i = i as usize;
                    if o.flags & FROZEN != 0 {
                        return Ok(Some(false));
                    }
                    if i < a.len() {
                        if matches!(a[i], Value::Empty) && o.flags & NOT_EXTENSIBLE != 0 {
                            return Ok(Some(false));
                        }
                        a[i] = v.clone();
                        return Ok(Some(true));
                    }
                    if o.flags & NOT_EXTENSIBLE != 0 {
                        return Ok(Some(false));
                    }
                    if i == a.len() {
                        a.push(v.clone());
                        return Ok(Some(true));
                    }
                    return self.define_own(o, k, Prop::data(v.clone(), WEC)).map(Some);
                }
                if k == Key::length && matches!(o.kind, Kind::Array(_)) {
                    return self.set_length(o, v).map(Some);
                }
            }
            Kind::Typed { ty, buf, off, len } => {
                if let Some(i) = k.as_index() {
                    let v = if matches!(ty, TA::I64 | TA::U64) { self.to_numeric(v)? } else { Value::Num(self.to_number(v)?) };
                    let at = *off + i as usize * ty.size();
                    if let Kind::Buffer(b) = &mut buf.m().kind {
                        if (i as usize) < *len && at + ty.size() <= b.len() {
                            ta_set(b, *ty, at, &v);
                        }
                    }
                    return Ok(Some(true));
                }
            }
            Kind::Function(_) | Kind::Native { .. } | Kind::Bound { .. } if matches!(k, Key::name | Key::length | Key::prototype) => self.materialize(o),
            Kind::Namespace(_) => return Ok(Some(false)),
            _ => {}
        }
        Ok(None)
    }
    fn set_length(&mut self, o: Obj, v: &Value) -> R<bool> {
        let n = self.to_number(v)?;
        if n < 0.0 || n.fract() != 0.0 || n > u32::MAX as f64 {
            return Err(self.range_error("Invalid array length"));
        }
        if o.flags & FROZEN != 0 {
            return Ok(false);
        }
        self.resize_array(o, n as usize)?;
        Ok(true)
    }
    pub fn resize_array(&mut self, o: Obj, n: usize) -> R<()> {
        if n > 100_000_000 {
            return Err(self.range_error("Invalid array length"));
        }
        self.reserve(n * size_of::<Value>())?;
        if let Kind::Array(a) | Kind::Arguments(a) = &mut o.m().kind {
            a.resize(n, Value::Empty);
        }
        Ok(())
    }

    /// Creates or replaces an own property. False when the object refuses.
    pub fn define_own(&mut self, o: Obj, k: Key, p: Prop) -> R<bool> {
        if let Some((t, h)) = self.proxy(o)? {
            return match self.trap(h, Key::define_property)? {
                Some(f) => {
                    let d = self.from_prop(&p);
                    Ok(self.call(&f, &h.into(), &[t.into(), k.to_value(), d])?.truthy())
                }
                None => self.define_own(t, k, p),
            };
        }
        match &mut o.m().kind {
            Kind::Array(a) | Kind::Arguments(a) => {
                if let Some(i) = k.as_index() {
                    let i = i as usize;
                    if o.flags & FROZEN != 0 || (o.flags & NOT_EXTENSIBLE != 0 && a.get(i).is_none_or(|v| matches!(v, Value::Empty))) {
                        return Ok(false);
                    }
                    let v = match p.slot {
                        Slot::V(v) => v,
                        // Element accessors are rare; their current value stands in.
                        Slot::A(g) => self.call(&g.0, &o.into(), &[])?,
                    };
                    if i >= a.len() {
                        self.resize_array(o, i + 1)?;
                    }
                    a[i] = v;
                    return Ok(true);
                }
                if k == Key::length && matches!(o.kind, Kind::Array(_)) {
                    if let Slot::V(v) = &p.slot {
                        return self.set_length(o, v);
                    }
                }
            }
            Kind::Typed { .. } if k.as_index().is_some() => {
                if let Slot::V(v) = &p.slot {
                    return Ok(self.set_exotic(o, k, v)?.unwrap_or(false));
                }
            }
            Kind::Function(_) | Kind::Native { .. } | Kind::Bound { .. } => self.materialize(o),
            _ => {}
        }
        if let Some(old) = o.props.get(k) {
            if old.flags & C == 0 {
                // Non-configurable: only a writable value may still change.
                let same = match (&old.slot, &p.slot) {
                    (Slot::V(a), Slot::V(b)) => old.flags & W != 0 || a.same_value(b),
                    (Slot::A(a), Slot::A(b)) => a.0.same_value(&b.0) && a.1.same_value(&b.1),
                    _ => false,
                };
                if !same || p.flags & C != 0 || (p.flags ^ old.flags) & E != 0 {
                    return Ok(false);
                }
            }
        } else if o.flags & NOT_EXTENSIBLE != 0 {
            return Ok(false);
        }
        o.m().props.set(k, p);
        Ok(true)
    }

    pub fn delete(&mut self, o: Obj, k: Key) -> R<bool> {
        if let Some((t, h)) = self.proxy(o)? {
            return match self.trap(h, Key::delete_property)? {
                Some(f) => Ok(self.call(&f, &h.into(), &[t.into(), k.to_value()])?.truthy()),
                None => self.delete(t, k),
            };
        }
        if o.flags & FROZEN != 0 {
            return Ok(!self.has_own(o, k)?);
        }
        match &mut o.m().kind {
            Kind::Array(a) | Kind::Arguments(a) => {
                if let Some(i) = k.as_index() {
                    if let Some(v) = a.get_mut(i as usize) {
                        *v = Value::Empty;
                    }
                    return Ok(true);
                }
            }
            Kind::Host(h) => {
                let (h, f) = (*h, self.hooks.delete);
                if f(self, o, h, k)? {
                    return Ok(true);
                }
            }
            Kind::Function(_) | Kind::Native { .. } | Kind::Bound { .. } => self.materialize(o),
            Kind::Namespace(m) => return Ok(!m.contains_key(&k)),
            _ => {}
        }
        match o.props.get(k) {
            Some(p) if p.flags & C == 0 => Ok(false),
            Some(_) => Ok(o.m().props.remove(k)),
            None => Ok(true),
        }
    }

    // ── queries ──

    pub fn get_own(&mut self, o: Obj, k: Key) -> R<Option<Prop>> {
        if let Some((t, h)) = self.proxy(o)? {
            return match self.trap(h, Key::get_own_property_descriptor)? {
                Some(f) => {
                    let d = self.call(&f, &h.into(), &[t.into(), k.to_value()])?;
                    match d.obj() {
                        Some(d) => self.to_prop(d, None).map(Some),
                        None => Ok(None),
                    }
                }
                None => self.get_own(t, k),
            };
        }
        Ok(match self.own(o, k)? {
            Own::No => None,
            Own::Val(v, f) => Some(Prop::data(v, f)),
            Own::Prop(p) => Some(p),
        })
    }
    pub fn has_own(&mut self, o: Obj, k: Key) -> R<bool> {
        if let Kind::Ordinary = o.kind {
            return Ok(o.props.get(k).is_some());
        }
        Ok(self.get_own(o, k)?.is_some())
    }
    pub fn has(&mut self, mut o: Obj, k: Key) -> R<bool> {
        loop {
            if let Some((t, h)) = self.proxy(o)? {
                match self.trap(h, Key::has)? {
                    Some(f) => return Ok(self.call(&f, &h.into(), &[t.into(), k.to_value()])?.truthy()),
                    None => o = t,
                }
                continue;
            }
            if self.has_own(o, k)? {
                return Ok(true);
            }
            match o.proto {
                Some(p) => o = p,
                None => return Ok(false),
            }
        }
    }
    pub fn get_proto(&mut self, o: Obj) -> R<Option<Obj>> {
        if let Some((t, h)) = self.proxy(o)? {
            return match self.trap(h, Key::get_prototype_of)? {
                Some(f) => Ok(self.call(&f, &h.into(), &[t.into()])?.obj()),
                None => self.get_proto(t),
            };
        }
        Ok(o.proto)
    }
    pub fn set_proto(&mut self, o: Obj, p: Option<Obj>) -> R<bool> {
        if let Some((t, h)) = self.proxy(o)? {
            return match self.trap(h, Key::set_prototype_of)? {
                Some(f) => Ok(self.call(&f, &h.into(), &[t.into(), p.into()])?.truthy()),
                None => self.set_proto(t, p),
            };
        }
        if o.proto == p {
            return Ok(true);
        }
        if o.flags & NOT_EXTENSIBLE != 0 {
            return Ok(false);
        }
        let mut x = p;
        while let Some(y) = x {
            if y == o {
                return Err(self.type_error("Cyclic __proto__ value"));
            }
            x = y.proto;
        }
        o.m().proto = p;
        Ok(true)
    }

    /// Own keys: indices, then strings, then symbols.
    pub fn own_keys(&mut self, o: Obj) -> R<Vec<Key>> {
        if let Some((t, h)) = self.proxy(o)? {
            return match self.trap(h, Key::own_keys)? {
                Some(f) => {
                    let r = self.call(&f, &h.into(), &[t.into()])?;
                    self.list_of(&r)?.iter().map(|v| self.to_key(v)).collect()
                }
                None => self.own_keys(t),
            };
        }
        self.keys_of(o)
    }
    fn keys_of(&mut self, o: Obj) -> R<Vec<Key>> {
        let n = match &o.kind {
            Kind::Array(a) | Kind::Arguments(a) => a.len(),
            Kind::Typed { len, .. } => *len,
            Kind::Primitive(Value::Str(s)) => s.len(),
            _ => o.props.len(),
        };
        self.reserve(n * 16)?;
        let mut out: Vec<Key> = match &o.kind {
            Kind::Array(a) | Kind::Arguments(a) => (0..a.len() as u32).filter(|i| !matches!(a[*i as usize], Value::Empty)).map(Key::index).collect(),
            Kind::Typed { len, .. } => (0..*len as u32).map(Key::index).collect(),
            Kind::Primitive(Value::Str(s)) => (0..s.len() as u32).map(Key::index).collect(),
            Kind::Namespace(m) => {
                let mut v: Vec<Key> = m.keys().copied().collect();
                v.sort_by_key(|k| k.to_js());
                v
            }
            Kind::Host(h) => (self.hooks.keys)(self, o, *h),
            Kind::Function(_) | Kind::Native { .. } | Kind::Bound { .. } => {
                self.materialize(o);
                vec![]
            }
            _ => vec![],
        };
        if matches!(o.kind, Kind::Array(_) | Kind::Primitive(Value::Str(_))) {
            out.push(Key::length);
        }
        let (mut idx, mut strs, mut syms) = (vec![], vec![], vec![]);
        for (k, _) in o.props.iter() {
            if k.as_index().is_some() {
                idx.push(k);
            } else if !k.is_symbol() {
                strs.push(k);
            } else if !is_private(k) {
                syms.push(k);
            }
        }
        idx.sort();
        out.extend(idx);
        out.extend(strs);
        out.extend(syms);
        Ok(out)
    }
    /// Own enumerable string keys, as `Object.keys`.
    pub fn enum_keys(&mut self, o: Obj) -> R<Vec<Key>> {
        if let Kind::Ordinary = o.kind {
            let mut v: Vec<Key> = o.props.iter().filter(|(k, p)| p.enumerable() && !k.is_symbol()).map(|p| p.0).collect();
            if v.iter().any(|k| k.as_index().is_some()) {
                // Stable: indices ascending first, names keep insertion order.
                v.sort_by_key(|k| k.as_index().unwrap_or(u32::MAX));
            }
            return Ok(v);
        }
        let mut out = vec![];
        for k in self.own_keys(o)? {
            if !k.is_symbol() && self.get_own(o, k)?.is_some_and(|p| p.enumerable()) {
                out.push(k);
            }
        }
        Ok(out)
    }
    pub fn for_in_keys(&mut self, v: &Value) -> R<Vec<Key>> {
        let first = self.to_object(v)?;
        let mut out = self.enum_keys(first)?;
        let mut o = self.get_proto(first)?;
        let mut seen: Option<std::collections::HashSet<Key>> = None;
        while let Some(x) = o {
            // Most prototypes contribute nothing enumerable.
            let more = self.enum_keys(x)?;
            if !more.is_empty() {
                let mut s = match seen.take() {
                    Some(s) => s,
                    None => self.own_keys(first)?.into_iter().collect(),
                };
                for k in more {
                    if s.insert(k) {
                        out.push(k);
                    }
                }
                s.extend(self.own_keys(x)?);
                seen = Some(s);
            }
            o = self.get_proto(x)?;
        }
        Ok(out)
    }
    /// CopyDataProperties, for spread and rest.
    pub fn copy_props(&mut self, to: Obj, from: &Value, skip: &[Key]) -> R<()> {
        if from.is_nullish() {
            return Ok(());
        }
        let s = self.to_object(from)?;
        for k in self.own_keys(s)? {
            if skip.contains(&k) {
                continue;
            }
            if self.get_own(s, k)?.is_some_and(|p| p.enumerable()) {
                let v = self.get(s, k)?;
                self.define_own(to, k, Prop::data(v, WEC))?;
            }
        }
        Ok(())
    }

    pub fn length_of(&mut self, o: Obj) -> R<usize> {
        if let Kind::Array(a) = &o.kind {
            return Ok(a.len());
        }
        let l = self.get(o, Key::length)?;
        let n = self.to_number(&l)?;
        Ok(if n > 0.0 { n.min(9007199254740991.0) as usize } else { 0 })
    }
    /// Elements of an array-like.
    pub fn list_of(&mut self, v: &Value) -> R<Vec<Value>> {
        if v.is_nullish() {
            return Ok(vec![]);
        }
        let Some(o) = v.obj() else { return Err(self.type_error("CreateListFromArrayLike called on non-object")) };
        if let Kind::Array(a) = &o.kind {
            self.reserve(a.len() * size_of::<Value>())?;
            return Ok(a.iter().map(|v| v.clone().unhole()).collect());
        }
        let n = self.length_of(o)?;
        if n > 10_000_000 {
            return Err(self.range_error("Invalid array length"));
        }
        (0..n as u32).map(|i| self.get(o, Key::index(i))).collect()
    }

    // ── descriptors ──

    pub fn from_prop(&mut self, p: &Prop) -> Value {
        let o = self.object();
        let m = &mut o.m().props;
        let b = |f| Prop::data(Value::Bool(p.flags & f != 0), WEC);
        match &p.slot {
            Slot::V(v) => {
                m.set(Key::value, Prop::data(v.clone(), WEC));
                m.set(Key::writable, b(W));
            }
            Slot::A(a) => {
                m.set(Key::k_get, Prop::data(a.0.clone(), WEC));
                m.set(Key::k_set, Prop::data(a.1.clone(), WEC));
            }
        }
        m.set(Key::enumerable, b(E));
        m.set(Key::configurable, b(C));
        o.into()
    }
    /// Descriptor object → property, filling gaps from the existing one.
    pub fn to_prop(&mut self, d: Obj, old: Option<Prop>) -> R<Prop> {
        let mut flags = old.as_ref().map_or(0, |p| p.flags);
        for (k, f) in [(Key::enumerable, E), (Key::configurable, C), (Key::writable, W)] {
            if self.has(d, k)? {
                flags = if self.get(d, k)?.truthy() { flags | f } else { flags & !f };
            }
        }
        let (hg, hs) = (self.has(d, Key::k_get)?, self.has(d, Key::k_set)?);
        if hg || hs {
            let mut a = match &old {
                Some(Prop { slot: Slot::A(a), .. }) => (**a).clone(),
                _ => Default::default(),
            };
            for (h, k, first) in [(hg, Key::k_get, true), (hs, Key::k_set, false)] {
                if h {
                    let f = self.get(d, k)?;
                    if !f.is_undef() && !f.callable() {
                        return Err(self.type_error(format!("{}ter must be a function: {}", if first { "Get" } else { "Set" }, self.brief(&f))));
                    }
                    if first { a.0 = f } else { a.1 = f }
                }
            }
            if self.has(d, Key::value)? || self.has(d, Key::writable)? {
                return Err(self.type_error("Invalid property descriptor. Cannot both specify accessors and a value or writable attribute"));
            }
            return Ok(Prop::accessor(a.0, a.1, flags & !W));
        }
        if self.has(d, Key::value)? {
            return Ok(Prop::data(self.get(d, Key::value)?, flags));
        }
        Ok(match old {
            Some(o) if matches!(o.slot, Slot::V(_)) || !self.has(d, Key::writable)? => {
                let mut o = o;
                o.flags = flags;
                o
            }
            _ => Prop::data(Value::Undefined, flags),
        })
    }

    // ── conversions ──

    /// Short text for error messages.
    pub fn brief(&self, v: &Value) -> String {
        match v {
            Value::Undefined | Value::Empty => "undefined".into(),
            Value::Null => "null".into(),
            Value::Bool(b) => b.to_string(),
            Value::Num(n) => num::to_string(*n),
            Value::Str(s) => s.to_string().chars().take(80).collect(),
            Value::Sym(k) => format!("Symbol({k})"),
            Value::Big(b) => format!("{b}n"),
            Value::Obj(o) if o.is_error() => self.describe_error(*o),
            Value::Obj(o) if o.callable() => "function".into(),
            Value::Obj(o) if o.array().is_some() => "[object Array]".into(),
            Value::Obj(_) => "#<Object>".into(),
        }
    }
    pub fn type_of(&self, v: &Value) -> Value {
        Value::Str(Key::new(match v {
            Value::Undefined | Value::Empty => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::Sym(_) => "symbol",
            Value::Big(_) => "bigint",
            Value::Obj(o) => if o.callable() { "function" } else { "object" },
        }).to_js())
    }
    pub fn to_primitive(&mut self, v: &Value, hint: &str) -> R {
        let Some(o) = v.obj() else { return Ok(v.clone()) };
        if let Some(f) = self.method_of(v, Key::sym_to_primitive)? {
            let r = self.call(&f, v, &[Value::str(hint)])?;
            return if r.obj().is_some() { Err(self.type_error("Cannot convert object to primitive value")) } else { Ok(r) };
        }
        let order = if hint == "string" { [Key::to_string, Key::value_of] } else { [Key::value_of, Key::to_string] };
        for k in order {
            let f = self.get(o, k)?;
            if f.callable() {
                let r = self.call(&f, v, &[])?;
                if r.obj().is_none() {
                    return Ok(r);
                }
            }
        }
        Err(self.type_error("Cannot convert object to primitive value"))
    }
    pub fn to_str(&mut self, v: &Value) -> R<JsStr> {
        Ok(match v {
            Value::Str(s) => s.clone(),
            Value::Num(n) => {
                if *n >= 0.0 && *n < 1e9 && n.fract() == 0.0 && !(*n == 0.0 && n.is_sign_negative()) && *n < 10.0 {
                    return Ok(Key::char_str(48 + *n as u16));
                }
                num::to_js(*n)
            }
            Value::Bool(b) => Key::new(if *b { "true" } else { "false" }).to_js(),
            Value::Undefined | Value::Empty => Key::undefined.to_js(),
            Value::Null => Key::k_null.to_js(),
            Value::Big(b) => JsStr::new(&b.to_string()),
            Value::Sym(_) => return Err(self.type_error("Cannot convert a Symbol value to a string")),
            Value::Obj(_) => {
                let p = self.to_primitive(v, "string")?;
                return self.to_str(&p);
            }
        })
    }
    pub fn to_string(&mut self, v: &Value) -> R<String> {
        Ok(self.to_str(v)?.to_string())
    }
    pub fn to_number(&mut self, v: &Value) -> R<f64> {
        Ok(match v {
            Value::Num(n) => *n,
            Value::Undefined | Value::Empty => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => *b as u8 as f64,
            Value::Str(s) => num::parse(s),
            Value::Sym(_) => return Err(self.type_error("Cannot convert a Symbol value to a number")),
            Value::Big(_) => return Err(self.type_error("Cannot convert a BigInt value to a number")),
            Value::Obj(_) => {
                let p = self.to_primitive(v, "number")?;
                return self.to_number(&p);
            }
        })
    }
    pub fn to_numeric(&mut self, v: &Value) -> R {
        let p = self.to_primitive(v, "number")?;
        if let Value::Big(_) = p { Ok(p) } else { self.to_number(&p).map(Value::Num) }
    }
    /// ToIntegerOrInfinity.
    pub fn to_int(&mut self, v: &Value) -> R<f64> {
        let n = self.to_number(v)?;
        Ok(if n.is_nan() { 0.0 } else { n.trunc() + 0.0 })
    }
    pub fn to_int32(&mut self, v: &Value) -> R<i32> {
        self.to_number(v).map(num::to_int32)
    }
    pub fn to_key(&mut self, v: &Value) -> R<Key> {
        Ok(match v {
            Value::Str(s) => Key::from_js(s),
            Value::Num(n) => {
                let i = *n as u32;
                if i as f64 == *n && i < 1 << 31 { Key::index(i) } else { Key::from_js(&num::to_js(*n)) }
            }
            Value::Sym(k) => *k,
            Value::Obj(_) => {
                let p = self.to_primitive(v, "string")?;
                return self.to_key(&p);
            }
            _ => Key::from_js(&self.to_str(v)?),
        })
    }
    pub fn to_object(&mut self, v: &Value) -> R<Obj> {
        let p = match v {
            Value::Obj(o) => return Ok(*o),
            Value::Undefined | Value::Null | Value::Empty => return Err(self.type_error("Cannot convert undefined or null to object")),
            Value::Str(_) => self.p.string,
            Value::Num(_) => self.p.number,
            Value::Bool(_) => self.p.boolean,
            Value::Sym(_) => self.p.symbol,
            Value::Big(_) => self.p.bigint,
        };
        Ok(self.heap.alloc(Some(p), Kind::Primitive(v.clone())))
    }

    // ── operators ──

    pub fn concat(&mut self, a: &JsStr, b: &JsStr) -> R<JsStr> {
        if a.len() + b.len() > 1 << 29 {
            return Err(self.range_error("Invalid string length"));
        }
        Ok(a.concat(b))
    }
    pub fn add(&mut self, a: &Value, b: &Value) -> R {
        let (a, b) = (self.to_primitive(a, "default")?, self.to_primitive(b, "default")?);
        if matches!(a, Value::Str(_)) || matches!(b, Value::Str(_)) {
            let (x, y) = (self.to_str(&a)?, self.to_str(&b)?);
            return self.concat(&x, &y).map(Value::Str);
        }
        self.arith(&a, &b, |x, y| x + y, Big::add)
    }
    fn arith(&mut self, a: &Value, b: &Value, f: fn(f64, f64) -> f64, g: fn(&Big, &Big) -> super::big::Res) -> R {
        match (self.to_numeric(a)?, self.to_numeric(b)?) {
            (Value::Num(x), Value::Num(y)) => Ok(Value::Num(f(x, y))),
            (Value::Big(x), Value::Big(y)) => match g(&x, &y) {
                Ok(v) => Ok(Value::Big(Rc::new(v))),
                Err(m) => Err(self.range_error(m)),
            },
            _ => Err(self.type_error("Cannot mix BigInt and other types, use explicit conversions")),
        }
    }
    pub fn sub(&mut self, a: &Value, b: &Value) -> R {
        self.arith(a, b, |x, y| x - y, Big::sub)
    }
    pub fn mul(&mut self, a: &Value, b: &Value) -> R {
        self.arith(a, b, |x, y| x * y, Big::mul)
    }
    pub fn div(&mut self, a: &Value, b: &Value) -> R {
        self.arith(a, b, |x, y| x / y, Big::div)
    }
    pub fn rem(&mut self, a: &Value, b: &Value) -> R {
        self.arith(a, b, num::rem, Big::rem)
    }
    pub fn exp(&mut self, a: &Value, b: &Value) -> R {
        self.arith(a, b, pow, Big::pow)
    }
    pub fn bit_and(&mut self, a: &Value, b: &Value) -> R {
        self.arith(a, b, |x, y| (num::to_int32(x) & num::to_int32(y)) as f64, Big::and)
    }
    pub fn bit_or(&mut self, a: &Value, b: &Value) -> R {
        self.arith(a, b, |x, y| (num::to_int32(x) | num::to_int32(y)) as f64, Big::or)
    }
    pub fn bit_xor(&mut self, a: &Value, b: &Value) -> R {
        self.arith(a, b, |x, y| (num::to_int32(x) ^ num::to_int32(y)) as f64, Big::xor)
    }
    pub fn shl(&mut self, a: &Value, b: &Value) -> R {
        self.arith(a, b, |x, y| num::to_int32(x).wrapping_shl(num::to_int32(y) as u32) as f64, Big::shl)
    }
    pub fn shr(&mut self, a: &Value, b: &Value) -> R {
        self.arith(a, b, |x, y| num::to_int32(x).wrapping_shr(num::to_int32(y) as u32) as f64, Big::shr)
    }
    pub fn ushr(&mut self, a: &Value, b: &Value) -> R {
        self.arith(a, b, |x, y| (num::to_int32(x) as u32).wrapping_shr(num::to_int32(y) as u32) as f64, |_, _| Err("BigInts have no unsigned right shift, use >> instead"))
    }
    pub fn step(&mut self, v: &Value, d: i32) -> R {
        Ok(match self.to_numeric(v)? {
            Value::Big(b) => Value::Big(Rc::new(b.add(&Big::from(d as i64)).unwrap_or_default())),
            Value::Num(n) => Value::Num(n + d as f64),
            _ => unreachable!(),
        })
    }
    /// `a < b`; `None` when a NaN is involved. `left` evaluates `a` first.
    pub fn less(&mut self, a: &Value, b: &Value, left: bool) -> R<Option<bool>> {
        let (x, y);
        if left {
            x = self.to_primitive(a, "number")?;
            y = self.to_primitive(b, "number")?;
        } else {
            y = self.to_primitive(b, "number")?;
            x = self.to_primitive(a, "number")?;
        }
        if let (Value::Str(x), Value::Str(y)) = (&x, &y) {
            return Ok(Some(x < y));
        }
        let mut f = |v: &Value| if let Value::Big(b) = v { Ok(b.to_f64()) } else { self.to_number(v) };
        Ok(f(&x)?.partial_cmp(&f(&y)?).map(|o| o.is_lt()))
    }
    pub fn loose_eq(&mut self, a: &Value, b: &Value) -> R<bool> {
        Ok(match (a, b) {
            (x, y) if x.is_nullish() || y.is_nullish() => x.is_nullish() && y.is_nullish(),
            (Value::Obj(x), Value::Obj(y)) => x == y,
            (Value::Obj(_), y) => {
                let x = self.to_primitive(a, "default")?;
                self.loose_eq(&x, y)?
            }
            (x, Value::Obj(_)) => {
                let y = self.to_primitive(b, "default")?;
                self.loose_eq(x, &y)?
            }
            (Value::Str(_), Value::Str(_)) | (Value::Sym(_), _) | (_, Value::Sym(_)) | (Value::Big(_), Value::Big(_)) => a.strict_eq(b),
            (Value::Big(x), y) | (y, Value::Big(x)) => x.to_f64() == self.to_number(y)?,
            _ => self.to_number(a)? == self.to_number(b)?,
        })
    }
    pub fn instance_of(&mut self, v: &Value, c: &Value) -> R<bool> {
        self.check_stack()?;
        let Some(o) = c.obj() else { return Err(self.type_error("Right-hand side of 'instanceof' is not callable")) };
        let f = self.get(o, Key::sym_has_instance)?;
        if !f.is_nullish() && !matches!(&f.obj().map(|f| &f.data().kind), Some(Kind::Native { name: Key::sym_has_instance, .. })) {
            return Ok(self.call(&f, c, &[v.clone()])?.truthy());
        }
        if !o.callable() {
            return Err(self.type_error("Right-hand side of 'instanceof' is not callable"));
        }
        self.ordinary_instance_of(v, o)
    }
    pub fn ordinary_instance_of(&mut self, v: &Value, c: Obj) -> R<bool> {
        if let Kind::Bound { target, .. } = &c.kind {
            let t = *target;
            return self.instance_of(v, &t.into());
        }
        let Some(mut o) = v.obj() else { return Ok(false) };
        let Some(p) = self.get(c, Key::prototype)?.obj() else { return Err(self.type_error("Function has non-object prototype in instanceof check")) };
        while let Some(x) = self.get_proto(o)? {
            if x == p {
                return Ok(true);
            }
            o = x;
        }
        Ok(false)
    }
}

pub fn pow(x: f64, y: f64) -> f64 {
    if y.is_nan() || (x.abs() == 1.0 && y.is_infinite()) { f64::NAN } else { x.powf(y) }
}
