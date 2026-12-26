//! The virtual machine: frames, calls, exceptions, coroutines and jobs.

use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::ast::MethodKind;
use super::code::*;
use super::value::*;

pub type R<T = Value> = Result<T, Value>;

pub struct Field {
    pub key: Value,
    pub kind: Option<MethodKind>,
    pub init: Value,
}
pub struct Closure {
    pub proto: Rc<Proto>,
    pub env: Option<Env>,
    pub home: Option<Obj>,
    pub fields: Vec<Field>,
    pub name: Option<Key>,
}
impl Closure {
    pub fn trace(&self, m: &mut Marker) {
        m.env(self.env);
        if let Some(h) = self.home {
            m.obj(h);
        }
        for f in &self.fields {
            m.value(&f.key);
            m.value(&f.init);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Next,
    Throw,
    Return,
}
struct Handler {
    pc: u32,
    env: Option<Env>,
}
pub struct Frame {
    code: Rc<Code>,
    func: Obj,
    /// Saved registers while another frame runs.
    pc: u32,
    base: u32,
    env: Option<Env>,
    handlers: Vec<Handler>,
    args: Vec<Value>,
    new_target: Value,
    construct: bool,
    coro: Option<Obj>,
    /// The coroutine has been suspended before, so its caller is a job.
    resumed: bool,
    mode: Mode,
}
impl Frame {
    fn trace(&self, m: &mut Marker) {
        m.obj(self.func);
        m.env(self.env);
        self.handlers.iter().for_each(|h| m.env(h.env));
        m.values(&self.args);
        m.value(&self.new_target);
        if let Some(c) = self.coro {
            m.obj(c);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CoKind {
    Gen,
    Async,
    AsyncGen,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CoState {
    Start,
    Suspended,
    Running,
    Done,
}
pub struct GenState {
    pub kind: CoKind,
    pub state: CoState,
    frame: Option<Frame>,
    stack: Vec<Value>,
    pub promise: Option<Obj>,
    queue: VecDeque<(Mode, Value, Obj)>,
}
impl GenState {
    pub fn trace(&self, m: &mut Marker) {
        if let Some(f) = &self.frame {
            f.trace(m);
        }
        m.values(&self.stack);
        if let Some(p) = self.promise {
            m.obj(p);
        }
        for (_, v, p) in &self.queue {
            m.value(v);
            m.obj(*p);
        }
    }
}

#[derive(Clone)]
pub enum Cap {
    None,
    Promise(Obj),
    Custom(Value, Value),
}
#[derive(Clone)]
pub enum Reaction {
    Then { ful: Value, rej: Value, cap: Cap },
    Await(Obj),
}
impl Reaction {
    pub fn trace(&self, m: &mut Marker) {
        match self {
            Reaction::Then { ful, rej, cap } => {
                m.value(ful);
                m.value(rej);
                match cap {
                    Cap::None => {}
                    Cap::Promise(p) => m.obj(*p),
                    Cap::Custom(a, b) => {
                        m.value(a);
                        m.value(b);
                    }
                }
            }
            Reaction::Await(c) => m.obj(*c),
        }
    }
}
pub enum Job {
    React(Reaction, Value, bool),
    Thenable(Obj, Value, Value),
    Call(Value, Vec<Value>),
}

/// What made the last coroutine frame give up control.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Event {
    Await,
    Yield,
    Done,
}

/// Prototypes and other intrinsics.
macro_rules! protos {
    ($($n:ident)*) => {
        #[derive(Clone, Copy)]
        pub struct Protos { $(pub $n: Obj),*, pub typed: [Obj; 11] }
        impl Protos {
            fn new(o: Obj) -> Protos { Protos { $($n: o),*, typed: [o; 11] } }
            fn trace(&self, m: &mut Marker) { $(m.obj(self.$n);)* self.typed.iter().for_each(|o| m.obj(*o)); }
        }
    };
}
protos! {
    object function array string number boolean symbol bigint error type_error range_error syntax_error reference_error eval_error uri_error aggregate_error
    iterator async_iterator builtin_iter promise promise_ctor regexp date map set weakmap weakset weakref generator async_generator buffer typed_base dataview
    array_values iter_next arguments call apply reflect_apply
}

/// Callbacks through which the embedder implements exotic host objects.
#[derive(Clone, Copy)]
pub struct Hooks {
    pub get: fn(&mut Vm, Obj, Host, Key) -> R<Option<Value>>,
    /// Returns whether the write was handled.
    pub set: fn(&mut Vm, Obj, Host, Key, &Value) -> R<bool>,
    pub delete: fn(&mut Vm, Obj, Host, Key) -> R<bool>,
    pub keys: fn(&mut Vm, Obj, Host) -> Vec<Key>,
    pub import: fn(&mut Vm, &str, Option<&Rc<Source>>) -> R,
    /// Value of a global name nothing declares.
    pub missing: fn(&mut Vm, Key) -> Option<Value>,
}

pub struct Vm {
    pub heap: Heap,
    pub stack: Vec<Value>,
    frames: Vec<Frame>,
    // Registers of the running frame.
    pc: u32,
    base: usize,
    env: Option<Env>,
    pub global: Obj,
    pub glex: FxMap<Key, (Value, bool)>,
    /// Global object lookups: key, number of script-level bindings then, slot.
    gcache: Box<[(Key, u32, u32); 256]>,
    pub p: Protos,
    pub jobs: VecDeque<Job>,
    /// `new.target` for the native being entered (undefined for plain calls).
    pub new_target: Value,
    /// The native function being entered.
    pub callee: Obj,
    native_depth: u32,
    /// How often native code ran a function, and how often `exec` began.
    runs: u32,
    entries: u32,
    event: Event,
    templates: FxMap<(usize, u32), Obj>,
    pub hooks: Hooks,
    /// Values kept alive for the embedder.
    pub roots: Vec<Value>,
    /// Embedder state; traced through `trace_data`.
    pub data: Option<Box<dyn std::any::Any>>,
    pub trace_data: fn(&dyn std::any::Any, &mut Marker),
    pub rejected: VecDeque<Obj>,
    pub symbols: FxMap<JsStr, Key>,
    pub deadline: Option<Instant>,
    /// Ends whatever runs, once set from another thread.
    pub stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Script execution was aborted; nothing may catch the error.
    pub killed: bool,
    pub random: u64,
    pub modules: Vec<super::module::Module>,
    pub module_map: std::collections::HashMap<String, u32>,
}

const MAX_FRAMES: usize = 9000;
const MAX_NATIVE: u32 = 700;

impl Drop for Vm {
    fn drop(&mut self) {
        super::value::end();
    }
}

impl Vm {
    pub fn new() -> Vm {
        super::value::start();
        let mut heap = Heap::default();
        heap.plan();
        let object = heap.alloc(None, Kind::Ordinary);
        let global = heap.alloc(Some(object), Kind::Ordinary);
        let mut vm = Vm {
            heap,
            stack: Vec::with_capacity(4096),
            frames: Vec::with_capacity(64),
            pc: 0,
            base: 0,
            env: None,
            global,
            glex: FxMap::default(),
            gcache: Box::new([(Key::empty, u32::MAX, 0); 256]),
            p: Protos::new(object),
            jobs: VecDeque::new(),
            new_target: Value::Undefined,
            callee: object,
            native_depth: 0,
            runs: 0,
            entries: 0,
            event: Event::Done,
            templates: FxMap::default(),
            hooks: Hooks { get: |_, _, _, _| Ok(None), set: |_, _, _, _, _| Ok(false), delete: |_, _, _, _| Ok(false), keys: |_, _, _| vec![], missing: |_, _| None, import: |vm, _, _| Err(vm.type_error("Dynamic import is not available")) },
            roots: vec![],
            data: None,
            trace_data: |_, _| {},
            rejected: VecDeque::new(),
            symbols: FxMap::default(),
            deadline: None,
            stop: None,
            killed: false,
            random: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1,
            modules: vec![],
            module_map: Default::default(),
        };
        super::builtins::install(&mut vm);
        vm
    }

    // ── errors ──

    pub fn error(&mut self, proto: Obj, msg: &str) -> Value {
        let e = self.heap.alloc(Some(proto), Kind::Error);
        e.m().props.set(Key::message, Prop::data(Value::str(msg), WC));
        self.capture_stack(e);
        Value::Obj(e)
    }
    pub fn type_error(&mut self, msg: impl AsRef<str>) -> Value {
        self.error(self.p.type_error, msg.as_ref())
    }
    pub fn range_error(&mut self, msg: impl AsRef<str>) -> Value {
        self.error(self.p.range_error, msg.as_ref())
    }
    pub fn capture_stack(&mut self, e: Obj) {
        let trace = self.trace_text();
        let head = self.describe_error(e);
        let s = if trace.is_empty() { head } else { format!("{head}\n{trace}") };
        e.m().props.set(Key::stack, Prop::data(Value::from(s), WC));
    }
    /// `Name: message` without running script.
    pub fn describe_error(&self, e: Obj) -> String {
        let data = |k| {
            let mut o = Some(e);
            while let Some(x) = o {
                if let Some(Prop { slot: Slot::V(v), .. }) = x.props.get(k) {
                    return match v {
                        Value::Str(s) => s.to_string(),
                        _ => String::new(),
                    };
                }
                o = x.proto;
            }
            String::new()
        };
        let (n, m) = (data(Key::name), data(Key::message));
        let n = if n.is_empty() { "Error".into() } else { n };
        if m.is_empty() { n } else { format!("{n}: {m}") }
    }
    fn trace_text(&self) -> String {
        let mut out = vec![];
        for (i, f) in self.frames.iter().enumerate().rev().take(12) {
            let pc = if i + 1 == self.frames.len() { self.pc } else { f.pc };
            let Kind::Function(c) = &f.func.kind else { continue };
            let name = c.name.unwrap_or(c.proto.func.name).to_string();
            let i = f.code.positions.partition_point(|p| p.0 < pc);
            let (l, col) = c.proto.src.locate(if i > 0 { f.code.positions[i - 1].1 } else { c.proto.func.start });
            let at = format!("{}:{l}:{col}", c.proto.src.url);
            out.push(if name.is_empty() { format!("    at {at}") } else { format!("    at {name} ({at})") });
        }
        out.join("\n")
    }
    /// Source text of the expression about to be called.
    fn callee_text(&self) -> String {
        let Some(f) = self.frames.last() else { return "value".into() };
        let Kind::Function(c) = &f.func.kind else { return "value".into() };
        let i = f.code.positions.partition_point(|p| p.0 < self.pc);
        if i == 0 {
            return "value".into();
        }
        let end = (f.code.positions[i - 1].1 as usize).min(c.proto.src.text.len());
        let t = &c.proto.src.text;
        let mut st = end;
        for (i, ch) in t[..end].char_indices().rev() {
            if !(super::token::is_id_part(ch) || ch == '.' || ch == '#') || end - i > 80 {
                break;
            }
            st = i;
        }
        if st == end { "expression".into() } else { t[st..end].into() }
    }

    // ── allocation ──

    pub fn object(&mut self) -> Obj {
        self.heap.alloc(Some(self.p.object), Kind::Ordinary)
    }
    pub fn array(&mut self, v: Vec<Value>) -> Value {
        Value::Obj(self.heap.alloc(Some(self.p.array), Kind::Array(v)))
    }
    pub fn native(&mut self, name: &str, len: u8, f: Native) -> Obj {
        self.heap.alloc(Some(self.p.function), Kind::Native { f, name: Key::new(name), len, ctor: false, data: vec![] })
    }
    /// Native closure over `data`, read back with `vm.data_of(i)`.
    pub fn native_with(&mut self, len: u8, data: Vec<Value>, f: Native) -> Value {
        Value::Obj(self.heap.alloc(Some(self.p.function), Kind::Native { f, name: Key::empty, len, ctor: false, data }))
    }
    pub fn data_of(&self, i: usize) -> Value {
        if let Kind::Native { data, .. } = &self.callee.kind { data[i].clone() } else { Value::Undefined }
    }
    /// Prototype for an object made by a native constructor.
    pub fn proto_for(&mut self, default: Obj) -> R<Obj> {
        match self.new_target.clone() {
            Value::Obj(nt) => Ok(self.get(nt, Key::prototype)?.obj().unwrap_or(default)),
            _ => Ok(default),
        }
    }
    pub fn iter_result(&mut self, v: Value, done: bool) -> Value {
        let o = self.object();
        let p = &mut o.m().props;
        p.set(Key::value, Prop::data(v, WEC));
        p.set(Key::done, Prop::data(Value::Bool(done), WEC));
        Value::Obj(o)
    }

    // ── garbage collection ──

    pub fn gc(&mut self) {
        let Vm { heap, stack, frames, env, global, glex, p, jobs, new_target, callee, templates, roots, data, trace_data, rejected, modules, .. } = self;
        heap.collect(|m| {
            m.values(stack);
            frames.iter().for_each(|f| f.trace(m));
            m.env(*env);
            m.obj(*global);
            m.obj(*callee);
            m.value(new_target);
            glex.values().for_each(|v| m.value(&v.0));
            p.trace(m);
            for j in jobs.iter() {
                match j {
                    Job::React(r, v, _) => {
                        r.trace(m);
                        m.value(v);
                    }
                    Job::Thenable(p, a, b) => {
                        m.obj(*p);
                        m.value(a);
                        m.value(b);
                    }
                    Job::Call(f, a) => {
                        m.value(f);
                        m.values(a);
                    }
                }
            }
            templates.values().for_each(|o| m.obj(*o));
            m.values(roots);
            rejected.iter().for_each(|o| m.obj(*o));
            modules.iter().for_each(|x| x.trace(m));
            if let Some(d) = data {
                trace_data(&**d, m);
            }
        });
    }
    /// Collects if enough was allocated. Only call where no native holds object handles.
    pub fn maybe_gc(&mut self) {
        if self.heap.due() || self.heap.again {
            let (t, over) = (std::time::Instant::now(), crate::alloc::used() > self.heap.room);
            self.gc();
            self.heap.again = false;
            crate::spent(4, t);
            // Using nearly all is fine, as long as there is no need to collect again and again.
            if over { crate::limits::check_rest() } else { crate::limits::check_memory() }
        }
    }

    // ── running code ──

    /// Runs embedder code that keeps object handles across script calls: no collection meanwhile.
    pub fn hold<T>(&mut self, f: impl FnOnce(&mut Vm) -> T) -> T {
        self.native_depth += 1;
        let r = f(self);
        self.native_depth -= 1;
        r
    }
    /// Runs a classic script; the result is its last expression's value.
    pub fn run_script(&mut self, text: &str, url: &str, line0: u32) -> R {
        let src = Source::new(url, text.into(), line0);
        let f = self.compile_script(src)?;
        self.call(&Value::Obj(f), &Value::Obj(self.global), &[])
    }
    pub fn compile_script(&mut self, src: Rc<Source>) -> R<Obj> {
        let t = std::time::Instant::now();
        let parsed = super::parser::parse_script(&src.text);
        crate::spent(5, t);
        let code = match parsed {
            Ok(fb) => super::compile::script(&fb, src.clone()),
            Err(e) => return Err(self.syntax_error(&src, &e)),
        };
        let code = code.map_err(|m| self.error(self.p.syntax_error, &m))?;
        Ok(self.wrap_code(src, code, super::ast::FnFlags::default(), None))
    }
    pub fn syntax_error(&mut self, src: &Source, e: &super::token::SyntaxError) -> Value {
        let (l, c) = src.locate(e.pos as u32);
        self.error(self.p.syntax_error, &format!("{} ({}:{l}:{c})", e.msg, src.url))
    }
    /// Function object for top-level code.
    pub fn wrap_code(&mut self, src: Rc<Source>, code: Rc<Code>, flags: super::ast::FnFlags, env: Option<Env>) -> Obj {
        let func = super::ast::Func { name: Key::empty, self_name: false, flags, start: 0, end: src.text.len() as u32, text: 0, length: 0, #[cfg(test)] refs: Box::new([]) };
        let proto = Proto { func: Rc::new(func), src, scope: None, code: Some(code).into() };
        self.heap.alloc(Some(self.p.function), Kind::Function(Box::new(Closure { proto: Rc::new(proto), env, home: None, fields: vec![], name: None })))
    }

    fn code_of(&mut self, p: &Rc<Proto>) -> R<Rc<Code>> {
        if let Some(c) = &*p.code.borrow() {
            return Ok(c.clone());
        }
        let t = std::time::Instant::now();
        let made = super::compile::function(p);
        crate::spent(6, t);
        match made {
            Ok(c) => { 
                *p.code.borrow_mut() = Some(c.clone());
                Ok(c)
            }
            Err(m) => Err(self.error(self.p.syntax_error, &m)),
        }
    }

    /// Whether native code called itself as often as the stack allows.
    #[inline]
    pub fn too_deep(&self) -> bool {
        self.native_depth > MAX_NATIVE || crate::limits::deep()
    }
    pub fn check_stack(&mut self) -> R<()> {
        if self.too_deep() { Err(self.range_error("Maximum call stack size exceeded")) } else { Ok(()) }
    }

    /// Calls any callable from native code.
    pub fn call(&mut self, f: &Value, this: &Value, args: &[Value]) -> R {
        let Some(o) = f.obj() else { return Err(self.type_error(format!("{} is not a function", self.brief(f)))) };
        match &o.kind {
            Kind::Native { f, .. } => {
                let f = *f;
                let nt = std::mem::take(&mut self.new_target);
                let callee = std::mem::replace(&mut self.callee, o);
                self.native_depth += 1;
                let r = if self.too_deep() { Err(self.range_error("Maximum call stack size exceeded")) } else { f(self, this, args) };
                self.native_depth -= 1;
                self.callee = callee;
                self.new_target = nt;
                r
            }
            Kind::Function(_) => {
                self.stack.push(f.clone());
                self.stack.push(this.clone());
                self.stack.extend_from_slice(args);
                self.enter(o, args.len(), None)?;
                self.run(None)
            }
            Kind::Bound { target, this, args: b } => {
                self.check_stack()?;
                let all: Vec<Value> = b.iter().chain(args).cloned().collect();
                let (t, this) = (Value::Obj(*target), this.clone());
                self.call(&t, &this, &all)
            }
            Kind::Proxy(p) => {
                let Some((t, h)) = *p else { return Err(self.type_error("Cannot perform 'apply' on a revoked proxy")) };
                self.check_stack()?;
                // The search may run a getter while target and handler are only held here. The
                // call itself keeps everything on the stack of the engine.
                match self.hold(|vm| vm.trap(h, Key::apply))? {
                    Some(trap) => {
                        let a = self.array(args.to_vec());
                        self.call(&trap, &h.into(), &[t.into(), this.clone(), a])
                    }
                    None => self.call(&t.into(), this, args),
                }
            }
            _ => Err(self.type_error(format!("{} is not a function", self.brief(f)))),
        }
    }

    /// Whether calling `f` only means calling another function.
    fn relays(&self, f: Obj) -> bool {
        f == self.p.call || f == self.p.apply || f == self.p.reflect_apply || matches!(f.kind, Kind::Bound { .. })
    }
    /// Replaces a call through `call`, `apply` or `bind` on top of the stack (callee, `this` and
    /// `n` arguments) by the call that is meant, so that no native code gets in between. Returns
    /// the number of arguments.
    fn direct(&mut self, mut n: usize) -> R<usize> {
        // A call can be made to mean itself; that ends as recursion in native code.
        for _ in 0..1000 {
            let at = self.stack.len() - n - 2;
            let Some(f) = self.stack[at].obj().filter(|&f| self.relays(f)) else { return Ok(n) };
            if let Kind::Bound { target, this, args } = &f.data().kind {
                self.stack.splice(at..at + 2, [(*target).into(), this.clone()].into_iter().chain(args.iter().cloned()));
                n += args.len();
                continue;
            }
            // The rest is an ordinary native call if there is nothing to call.
            let to = at + 1 + (f == self.p.reflect_apply) as usize;
            if !self.stack.get(to).is_some_and(|t| t.callable()) {
                return Ok(n);
            }
            if f == self.p.call {
                self.stack.remove(at);
                if n == 0 {
                    self.stack.push(Value::Undefined);
                } else {
                    n -= 1;
                }
                continue;
            }
            let list = self.stack.get(to + 2).cloned().unwrap_or_default();
            if f == self.p.apply && list.is_nullish() {
                n = 0;
            } else {
                let l = self.hold(|vm| vm.list_of_args(&list))?;
                self.stack.truncate(to + 2);
                n = l.len();
                self.stack.extend(l);
            }
            self.stack.resize(to + 2 + n, Value::Undefined);
            self.stack.drain(at..to);
        }
        Ok(n)
    }
    /// Starts the call on top of the stack. True if it is a script function that has to run now;
    /// otherwise the result has replaced it.
    fn begin(&mut self, n: usize) -> R<bool> {
        let n = self.direct(n)?;
        let at = self.stack.len() - n - 2;
        let f = self.stack[at].clone();
        if let Some(Kind::Function(_)) = f.obj().map(|f| &f.data().kind) {
            self.enter(f.obj().unwrap(), n, None)?;
            return Ok(true);
        }
        let a = self.stack.split_off(at + 2);
        let this = self.pop();
        self.drop_top();
        let r = self.call(&f, &this, &a)?;
        self.stack.push(r);
        Ok(false)
    }

    pub fn is_ctor(&self, v: &Value) -> bool {
        let Some(mut o) = v.obj() else { return false };
        loop {
            o = match &o.kind {
                Kind::Native { ctor, .. } => return *ctor,
                Kind::Function(c) => {
                    let f = &c.proto.func.flags;
                    return f.class_ctor || !(f.arrow || f.method || f.is_async || f.generator);
                }
                Kind::Bound { target, .. } => *target,
                Kind::Proxy(Some((t, _))) => *t,
                _ => return false,
            };
        }
    }

    pub fn construct(&mut self, f: &Value, args: &[Value], nt: &Value) -> R {
        if !self.is_ctor(f) {
            return Err(self.type_error(format!("{} is not a constructor", self.brief(f))));
        }
        self.construct_known(f, args, nt)
    }
    /// `f` is a constructor for certain.
    fn construct_known(&mut self, f: &Value, args: &[Value], nt: &Value) -> R {
        let o = f.obj().unwrap();
        match &o.kind {
            Kind::Native { f, .. } => {
                let f = *f;
                let old = std::mem::replace(&mut self.new_target, nt.clone());
                let callee = std::mem::replace(&mut self.callee, o);
                self.native_depth += 1;
                let r = if self.too_deep() { Err(self.range_error("Maximum call stack size exceeded")) } else { f(self, &Value::Undefined, args) };
                self.native_depth -= 1;
                self.callee = callee;
                self.new_target = old;
                r
            }
            Kind::Function(_) => {
                let this = self.new_this(o, nt)?;
                self.stack.push(f.clone());
                self.stack.push(this);
                self.stack.extend_from_slice(args);
                self.enter(o, args.len(), Some(nt.clone()))?;
                self.run(None)
            }
            Kind::Bound { target, args: b, .. } => {
                self.check_stack()?;
                let all: Vec<Value> = b.iter().chain(args).cloned().collect();
                let t = Value::Obj(*target);
                let nt = if nt.strict_eq(f) { t.clone() } else { nt.clone() };
                self.construct_known(&t, &all, &nt)
            }
            Kind::Proxy(Some((t, h))) => {
                let (t, h) = (*t, *h);
                self.check_stack()?;
                match self.trap(h, Key::construct)? {
                    Some(trap) => {
                        let a = self.array(args.to_vec());
                        let r = self.call(&trap, &h.into(), &[t.into(), a, nt.clone()])?;
                        if r.obj().is_none() { Err(self.type_error("proxy [[Construct]] must return an object")) } else { Ok(r) }
                    }
                    None => {
                        let nt = if nt.strict_eq(f) { t.into() } else { nt.clone() };
                        self.construct_known(&t.into(), args, &nt)
                    }
                }
            }
            _ => unreachable!(),
        }
    }
    /// `this` for a constructor call: a fresh object, or the marker for derived classes.
    fn new_this(&mut self, f: Obj, nt: &Value) -> R {
        let Kind::Function(c) = &f.kind else { unreachable!() };
        if c.proto.func.flags.derived {
            return Ok(Value::Empty);
        }
        let p = self.get(nt.obj().unwrap(), Key::prototype)?.obj().unwrap_or(self.p.object);
        let o = self.heap.alloc(Some(p), Kind::Ordinary);
        self.init_fields(f, o)?;
        Ok(Value::Obj(o))
    }
    fn init_fields(&mut self, f: Obj, o: Obj) -> R<()> {
        let n = if let Kind::Function(c) = &f.kind { c.fields.len() } else { 0 };
        // Private methods are visible to every initializer.
        for pass in 0..2 {
            for i in 0..n {
                let Kind::Function(c) = &f.kind else { unreachable!() };
                let fl = &c.fields[i];
                let (key, init, kind) = (fl.key.clone(), fl.init.clone(), fl.kind);
                match kind {
                    Some(k) if pass == 0 => self.define_method(o, &key, init, k, 0)?,
                    None if pass == 1 => {
                        let v = if init.is_undef() { init } else { self.call(&init, &Value::Obj(o), &[])? };
                        self.define_field(o, &key, v)?;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
    pub fn define_field(&mut self, o: Obj, key: &Value, v: Value) -> R<()> {
        let k = self.to_key(key)?;
        if let Value::Sym(_) = key {
            // Private names bypass exotic behaviour.
            o.m().props.set(k, Prop::data(v, if is_private(k) { W } else { WEC }));
            return Ok(());
        }
        self.define_own(o, k, Prop::data(v, WEC))?;
        Ok(())
    }
    fn define_method(&mut self, o: Obj, key: &Value, f: Value, kind: MethodKind, enumerable: u8) -> R<()> {
        let k = self.to_key(key)?;
        if let Some(Kind::Function(c)) = f.obj().map(|f| &mut f.data().kind) {
            c.home = Some(c.home.unwrap_or(o));
            if c.proto.func.name == Key::empty {
                c.name = Some(k);
            }
        }
        if kind == MethodKind::Method {
            return self.define_own(o, k, Prop::data(f, WC | enumerable)).map(|_| ());
        }
        let (mut g, mut s) = match o.props.get(k).map(|p| &p.slot) {
            Some(Slot::A(a)) => (**a).clone(),
            _ => Default::default(),
        };
        if kind == MethodKind::Get { g = f } else { s = f }
        self.define_own(o, k, Prop::accessor(g, s, C | enumerable)).map(|_| ())
    }

    /// Pushes a frame for `f this args...` already on the stack.
    fn enter(&mut self, f: Obj, argc: usize, construct: Option<Value>) -> R<()> {
        let Kind::Function(c) = &f.kind else { unreachable!() };
        let flags = c.proto.func.flags;
        let base = self.stack.len() - argc;
        let fail = |vm: &mut Vm, e: Value| {
            vm.stack.truncate(base - 2);
            Err(e)
        };
        if flags.class_ctor && construct.is_none() {
            let e = self.type_error(format!("Class constructor {} cannot be invoked without 'new'", c.proto.func.name));
            return fail(self, e);
        }
        if self.frames.len() >= MAX_FRAMES || self.too_deep() {
            let e = self.range_error("Maximum call stack size exceeded");
            return fail(self, e);
        }
        let code = match { let held = c.proto.code.borrow().clone(); held } {
            Some(c) => c,
            None => match self.code_of(&c.proto) {
                Ok(c) => c,
                Err(e) => return fail(self, e),
            },
        };
        let args = if code.needs_args { self.stack[base..].to_vec() } else { vec![] };
        if argc > code.nparams as usize {
            self.stack.truncate(base + code.nparams as usize);
        }
        self.stack.resize(base + code.nlocals as usize, Value::Undefined);
        let mut coro = None;
        if flags.is_async && !flags.generator {
            let p = self.promise();
            let g = GenState { kind: CoKind::Async, state: CoState::Running, frame: None, stack: vec![], promise: Some(p), queue: VecDeque::new() };
            coro = Some(self.heap.alloc(None, Kind::Generator(Box::new(g))));
        }
        if let Some(t) = self.frames.last_mut() {
            t.pc = self.pc;
            t.base = self.base as u32;
            t.env = self.env;
        }
        self.pc = 0;
        self.base = base;
        self.env = c.env;
        let is_new = construct.is_some();
        self.frames.push(Frame {
            code,
            func: f,
            pc: 0,
            base: base as u32,
            env: c.env,
            handlers: vec![],
            args,
            new_target: construct.unwrap_or_default(),
            construct: is_new,
            coro,
            resumed: false,
            mode: Mode::Next,
        });
        Ok(())
    }
    /// Pops the running frame and restores its caller's registers.
    fn leave(&mut self) -> Frame {
        let f = self.frames.pop().unwrap();
        self.stack.truncate(self.base - 2);
        self.restore();
        f
    }
    #[inline(always)]
    fn restore(&mut self) {
        if let Some(t) = self.frames.last() {
            self.pc = t.pc;
            self.base = t.base as usize;
            self.env = t.env;
        }
    }

    /// Runs the top frame to completion (or suspension).
    fn run(&mut self, mut pending: Option<Value>) -> R {
        let stop = self.frames.len() - 1;
        // Native code may call many short functions, none of which gets to look at the clock.
        self.runs = self.runs.wrapping_add(1);
        if self.runs & 0xff == 0 {
            if let Err(e) = self.check_budget() {
                pending = Some(e);
            } else if crate::limits::full() {
                (self.killed, self.heap.late) = (true, true);
                pending = Some(self.range_error("Out of memory"));
            }
        }
        self.native_depth += 1;
        // The target of a native constructor up the stack is not ours.
        let nt = std::mem::take(&mut self.new_target);
        let r = loop {
            let e = match pending.take() {
                Some(e) => e,
                None => match self.exec(stop) {
                    Ok(v) => break Ok(v),
                    Err(e) => e,
                },
            };
            match self.unwind(e, stop) {
                Ok(None) => {}
                Ok(Some(v)) => break Ok(v),
                Err(e) => break Err(e),
            }
        };
        self.native_depth -= 1;
        self.new_target = nt;
        r
    }
    fn unwind(&mut self, e: Value, stop: usize) -> R<Option<Value>> {
        while self.frames.len() > stop {
            let f = self.frames.last_mut().unwrap();
            if let (Some(h), false) = (f.handlers.pop(), self.killed) {
                self.stack.truncate(self.base + f.code.nlocals as usize);
                self.pc = h.pc;
                self.env = h.env;
                self.stack.push(e);
                return Ok(None);
            }
            let f = self.leave();
            if let Some(c) = f.coro {
                let Kind::Generator(g) = &mut c.m().kind else { unreachable!() };
                g.state = CoState::Done;
                self.event = Event::Done;
                if let (CoKind::Async, Some(p)) = (g.kind, g.promise) {
                    self.reject(p, e);
                    let v = if f.resumed { Value::Undefined } else { Value::Obj(p) };
                    if self.frames.len() == stop {
                        return Ok(Some(v));
                    }
                    self.stack.push(v);
                    return Ok(None);
                }
            }
        }
        Err(e)
    }

    /// Saves the running frame into its coroutine and pops it.
    fn suspend(&mut self, state: CoState) -> Frame {
        let c = self.frames.last().unwrap().coro.unwrap();
        let saved = self.stack.split_off(self.base - 2);
        // `leave` truncates to a position that is now the end.
        let (pc, env, base) = (self.pc, self.env, self.base);
        self.stack.truncate(base - 2);
        let mut f = self.leave();
        let marker = Frame { code: f.code.clone(), func: f.func, pc, base: 0, env, handlers: std::mem::take(&mut f.handlers), args: std::mem::take(&mut f.args), new_target: f.new_target.clone(), construct: false, coro: Some(c), resumed: true, mode: Mode::Next };
        let Kind::Generator(g) = &mut c.m().kind else { unreachable!() };
        g.frame = Some(marker);
        g.stack = saved;
        g.state = state;
        f
    }
    fn resume(&mut self, c: Obj, mode: Mode, v: Value) -> R {
        let Kind::Generator(g) = &mut c.m().kind else { unreachable!() };
        let started = g.state != CoState::Start;
        g.state = CoState::Running;
        let mut f = g.frame.take().unwrap();
        let saved = std::mem::take(&mut g.stack);
        if self.too_deep() {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        if let Some(t) = self.frames.last_mut() {
            t.pc = self.pc;
            t.base = self.base as u32;
            t.env = self.env;
        }
        self.base = self.stack.len() + 2;
        self.stack.extend(saved);
        self.pc = f.pc;
        self.env = f.env;
        f.base = self.base as u32;
        f.mode = mode;
        let mut pending = None;
        if mode == Mode::Throw {
            // Delegating generators forward the exception to the inner iterator.
            let ops = &f.code.ops;
            if !matches!(ops.get(self.pc as usize), Some(Op::Jmp(t)) if matches!(ops[*t as usize], Op::YieldStar(_))) {
                pending = Some(v.clone());
            }
        }
        if started && pending.is_none() {
            self.stack.push(v);
        }
        self.frames.push(f);
        self.run(pending)
    }

    // ── generators ──

    /// `next`, `throw` and `return` of synchronous generators.
    pub fn gen_resume(&mut self, this: &Value, mode: Mode, v: Value) -> R {
        let Some(c) = this.obj() else { return Err(self.type_error("next method called on incompatible receiver")) };
        let Kind::Generator(g) = &mut c.m().kind else { return Err(self.type_error("next method called on incompatible receiver")) };
        if g.kind == CoKind::AsyncGen {
            let p = self.promise();
            g.queue.push_back((mode, v, p));
            if !matches!(g.state, CoState::Running) {
                self.async_gen_drain(c);
            }
            return Ok(p.into());
        }
        match g.state {
            CoState::Running => return Err(self.type_error("Generator is already running")),
            CoState::Start if mode != Mode::Next => g.state = CoState::Done,
            _ => {}
        }
        if g.state == CoState::Done {
            g.frame = None;
            g.stack = vec![];
            return match mode {
                Mode::Next => Ok(self.iter_result(Value::Undefined, true)),
                Mode::Return => Ok(self.iter_result(v, true)),
                Mode::Throw => Err(v),
            };
        }
        let v = self.resume(c, mode, v)?;
        let done = self.event == Event::Done;
        Ok(self.iter_result(v, done))
    }
    /// Serves queued requests of an async generator until it suspends or runs dry.
    fn async_gen_drain(&mut self, c: Obj) {
        loop {
            let Kind::Generator(g) = &mut c.m().kind else { return };
            let Some((mode, v, p)) = g.queue.front().cloned() else { return };
            if g.state == CoState::Start && mode != Mode::Next {
                g.state = CoState::Done;
            }
            if g.state == CoState::Done {
                g.queue.pop_front();
                match mode {
                    Mode::Throw => self.reject(p, v),
                    m => {
                        let r = self.iter_result(if m == Mode::Return { v } else { Value::Undefined }, true);
                        self.hold(|vm| vm.resolve(p, r));
                    }
                }
                continue;
            }
            if !self.async_gen_step(c, mode, v) {
                return;
            }
        }
    }
    /// Runs until the next suspension; false when it is waiting on a promise.
    fn async_gen_step(&mut self, c: Obj, mode: Mode, v: Value) -> bool {
        let r = self.resume(c, mode, v);
        let ev = self.event;
        if r.is_ok() && ev == Event::Await {
            return false;
        }
        let Kind::Generator(g) = &mut c.m().kind else { return false };
        let Some((_, _, p)) = g.queue.pop_front() else { return true };
        match r {
            Ok(v) => {
                let r = self.iter_result(v, ev == Event::Done);
                self.hold(|vm| vm.resolve(p, r));
            }
            Err(e) => self.reject(p, e),
        }
        true
    }

    // ── promises ──

    pub fn promise(&mut self) -> Obj {
        self.heap.alloc(Some(self.p.promise), Kind::Promise(Box::new(PromiseData { state: PState::Pending, reactions: vec![], handled: false })))
    }
    fn settle(&mut self, p: Obj, v: Value, rejected: bool) {
        let Kind::Promise(d) = &mut p.m().kind else { return };
        if !matches!(d.state, PState::Pending) {
            return;
        }
        d.state = if rejected { PState::Rejected(v.clone()) } else { PState::Fulfilled(v.clone()) };
        if rejected && !d.handled {
            self.rejected.push_back(p);
        }
        for r in std::mem::take(&mut d.reactions) {
            self.jobs.push_back(Job::React(r, v.clone(), rejected));
        }
    }
    pub fn reject(&mut self, p: Obj, e: Value) {
        self.settle(p, e, true);
    }
    pub fn resolve(&mut self, p: Obj, v: Value) {
        let Value::Obj(o) = &v else { return self.settle(p, v, false) };
        if *o == p {
            let e = self.type_error("Chaining cycle detected for promise");
            return self.reject(p, e);
        }
        // The caller may have both of them from nowhere but its own stack.
        match self.hold(|vm| vm.get(*o, Key::then)) {
            Ok(then) if then.callable() => self.jobs.push_back(Job::Thenable(p, v, then)),
            Ok(_) => self.settle(p, v, false),
            Err(e) => self.reject(p, e),
        }
    }
    /// The pair of functions given to a promise executor.
    pub fn resolvers(&mut self, p: Obj) -> (Value, Value) {
        let done = self.array(vec![Value::Bool(false)]);
        fn once(vm: &mut Vm) -> bool {
            let Value::Obj(d) = vm.data_of(1) else { return false };
            let Kind::Array(a) = &mut d.m().kind else { return false };
            !std::mem::replace(&mut a[0], Value::Bool(true)).truthy()
        }
        let res = self.native_with(1, vec![p.into(), done.clone()], |vm, _, a| {
            let p = vm.data_of(0).obj().unwrap();
            if once(vm) {
                vm.resolve(p, a.first().cloned().unwrap_or_default());
            }
            Ok(Value::Undefined)
        });
        let rej = self.native_with(1, vec![p.into(), done], |vm, _, a| {
            let p = vm.data_of(0).obj().unwrap();
            if once(vm) {
                vm.reject(p, a.first().cloned().unwrap_or_default());
            }
            Ok(Value::Undefined)
        });
        (res, rej)
    }
    /// `Promise.resolve(v)` for the built-in constructor.
    pub fn to_promise(&mut self, v: Value) -> Obj {
        if let Value::Obj(o) = &v {
            if matches!(o.kind, Kind::Promise(_)) && o.proto == Some(self.p.promise) {
                return *o;
            }
        }
        let p = self.promise();
        self.resolve(p, v);
        p
    }
    pub fn react(&mut self, p: Obj, r: Reaction) {
        let Kind::Promise(d) = &mut p.m().kind else { return };
        let (v, rejected) = match &d.state {
            PState::Pending => {
                d.handled = true;
                return d.reactions.push(r);
            }
            PState::Fulfilled(v) => (v.clone(), false),
            PState::Rejected(v) => (v.clone(), true),
        };
        if !std::mem::replace(&mut d.handled, true) && rejected {
            self.rejected.retain(|x| *x != p);
        }
        self.jobs.push_back(Job::React(r, v, rejected));
    }

    /// Calls from where nothing but the stack holds object handles, so that a function of a
    /// script may collect garbage. Other callables have handles of their own.
    fn call_kept(&mut self, f: &Value, this: &Value, args: &[Value]) -> R {
        match f.obj().map(|o| &o.data().kind) {
            Some(Kind::Function(_)) => self.call(f, this, args),
            _ => self.hold(|vm| vm.call(f, this, args)),
        }
    }
    /// Whatever is needed after a call has to be on the stack during it.
    fn run_job(&mut self, j: Job) -> R<()> {
        match j {
            Job::Call(f, a) => {
                self.call_kept(&f, &Value::Undefined, &a)?;
            }
            Job::Thenable(p, v, then) => {
                // A native promise can be linked without going through script.
                let (res, rej) = self.resolvers(p);
                self.stack.push(rej.clone());
                if let Err(e) = self.call_kept(&then, &v, &[res, rej.clone()]) {
                    self.call_kept(&rej, &Value::Undefined, &[e])?;
                }
            }
            Job::React(Reaction::Await(c), v, rejected) => {
                let mode = if rejected { Mode::Throw } else { Mode::Next };
                let Kind::Generator(g) = &c.kind else { return Ok(()) };
                self.stack.push(c.into());
                if g.kind == CoKind::AsyncGen {
                    if self.async_gen_step_await(c, mode, v) {
                        self.async_gen_drain(c);
                    }
                } else {
                    self.resume(c, mode, v)?;
                }
            }
            Job::React(Reaction::Then { ful, rej, cap }, v, rejected) => {
                let h = if rejected { rej } else { ful };
                match &cap {
                    Cap::None => {}
                    Cap::Promise(p) => self.stack.push((*p).into()),
                    Cap::Custom(a, b) => self.stack.extend([a.clone(), b.clone()]),
                }
                let r = if h.callable() {
                    self.call_kept(&h, &Value::Undefined, &[v])
                } else if rejected {
                    Err(v)
                } else {
                    Ok(v)
                };
                match (cap, r) {
                    (Cap::None, _) => {}
                    (Cap::Promise(p), Ok(v)) => self.hold(|vm| vm.resolve(p, v)),
                    (Cap::Promise(p), Err(e)) => self.reject(p, e),
                    (Cap::Custom(f, _), Ok(v)) | (Cap::Custom(_, f), Err(v)) => {
                        self.call_kept(&f, &Value::Undefined, &[v])?;
                    }
                }
            }
        }
        Ok(())
    }
    /// Continues after an `await`: the generator's own resumption mode must survive.
    fn async_gen_step_await(&mut self, c: Obj, mode: Mode, v: Value) -> bool {
        if let Kind::Generator(g) = &mut c.m().kind {
            if let (Mode::Next, Some(f)) = (mode, &mut g.frame) {
                // `yield*` and `return()` look at the mode after awaiting.
                let kept = f.mode;
                return self.async_gen_step(c, if kept == Mode::Return { Mode::Return } else { Mode::Next }, v);
            }
        }
        self.async_gen_step(c, mode, v)
    }
    /// Runs microtasks until none are left. Uncaught errors go to `report`.
    pub fn run_jobs(&mut self, report: fn(&mut Vm, Value)) {
        while let Some(j) = self.jobs.pop_front() {
            let at = self.stack.len();
            let r = self.run_job(j);
            self.stack.truncate(at);
            if let Err(e) = r {
                self.hold(|vm| report(vm, e));
            }
            if self.native_depth == 0 {
                self.maybe_gc();
            }
            if self.killed {
                self.jobs.clear();
            }
        }
    }

    // ── the interpreter loop ──

    /// Makes sure that `bytes` more fit into the memory a page may use.
    pub fn reserve(&mut self, bytes: usize) -> R<()> {
        let (max, n) = (crate::limits::memory(), bytes.min(isize::MAX as usize) as isize);
        let over = crate::alloc::used().saturating_add(n) > max && crate::limits::usage().saturating_add(n) > max;
        if !over && crate::limits::available(bytes) {
            return Ok(());
        }
        if n < max {
            // Some of what is in use may be garbage that nobody had a reason to look for. That takes
            // time, so not for every request of a script that goes on asking.
            self.heap.refused += 1;
            self.heap.late |= self.heap.refused <= 20;
            self.killed |= self.heap.refused > 10_000;
        }
        Err(self.range_error("Out of memory"))
    }
    /// The same for a list that grows to `n` values, which takes up to twice the space.
    pub fn reserve_values(&mut self, n: usize) -> R<()> {
        if n > 1 << 16 { self.reserve(n * 2 * size_of::<Value>()) } else { Ok(()) }
    }
    /// Called when memory use passed `heap.room`, with everything in use on the VM's own stack.
    /// Garbage can only be told apart while no native code is running; until then a script may
    /// go on up to the limit of the page.
    #[cold]
    #[inline(never)]
    fn crowded(&mut self) -> R<()> {
        let (rest, over) = (self.native_depth <= 1, crate::limits::usage() > self.heap.room);
        if !over && !(rest && self.heap.late) {
            return Ok(());
        }
        if let Some(n) = super::value::stress() {
            self.runs = self.runs.wrapping_add(1);
            if rest && self.runs % n == 0 {
                self.gc();
            }
            return Ok(());
        }
        if rest {
            self.gc();
            self.heap.again |= crate::limits::usage() > crate::limits::memory() / 2;
        }
        if crate::limits::full() || rest && over && crate::limits::scarce() {
            // Ends the script. What the page keeps nevertheless is looked at afterwards.
            (self.killed, self.heap.late) = (true, true);
            return Err(self.range_error("Out of memory"));
        }
        if !rest {
            self.heap.room = (crate::limits::usage() + (64 << 20)).min(crate::limits::memory());
            self.heap.late = true;
        }
        Ok(())
    }
    fn check_budget(&mut self) -> R<()> {
        if self.deadline.is_some_and(|d| Instant::now() > d) || self.stop.as_ref().is_some_and(|s| s.load(std::sync::atomic::Ordering::Relaxed)) {
            self.killed = true;
            return Err(self.error(self.p.error, "Script ran for too long and was stopped"));
        }
        Ok(())
    }
    pub fn set_budget(&mut self, d: Duration) {
        self.deadline = Some(Instant::now() + d);
        (self.killed, self.heap.refused) = (false, 0);
    }

    #[inline(always)]
    fn pop(&mut self) -> Value {
        debug_assert!(!self.stack.is_empty());
        // SAFETY: the compiler emits balanced stack code.
        unsafe { self.stack.pop().unwrap_unchecked() }
    }
    #[inline(always)]
    fn drop_top(&mut self) {
        let n = self.stack.len();
        self.stack.truncate(n - 1);
    }
    #[inline(always)]
    fn top(&mut self) -> &mut Value {
        let n = self.stack.len();
        &mut self.stack[n - 1]
    }
    #[inline(always)]
    fn env_at(&self, depth: u16) -> Env {
        let mut e = self.env.unwrap();
        for _ in 0..depth {
            e = e.d().parent.unwrap();
        }
        e
    }

    fn exec(&mut self, stop: usize) -> R {
        let mut code: *const Code;
        let mut pc: usize;
        let mut base: usize;
        // Every start counts as well: a loop may leave through an exception each time.
        self.entries = self.entries.wrapping_add(1);
        let mut ticks = (self.entries << 6).wrapping_sub(1);
        macro_rules! reload {
            () => {{
                code = Rc::as_ptr(&self.frames.last().unwrap().code);
                pc = self.pc as usize;
                base = self.base;
            }};
        }
        reload!();
        macro_rules! code {
            // SAFETY: the running frame holds a reference to the code.
            () => { unsafe { &*code } };
        }
        macro_rules! push { ($v:expr) => {{ let v = $v; self.stack.push(v) }}; }
        // Binary operators work on the stack in place while both sides are numbers.
        macro_rules! nums {
            (|$x:ident, $y:ident| $fast:expr, $slow:expr) => {{
                let n = self.stack.len();
                debug_assert!(n >= 2);
                // SAFETY: balanced stack code; numbers need no drop.
                unsafe {
                    let p = self.stack.as_mut_ptr().add(n - 2);
                    if let (Value::Num($x), Value::Num($y)) = (&*p, &*p.add(1)) {
                        let ($x, $y) = (*$x, *$y);
                        self.stack.set_len(n - 1);
                        std::ptr::write(p, $fast);
                    } else {
                        let b = self.pop();
                        let a = self.pop();
                        let r = $slow(self, &a, &b)?;
                        push!(r);
                    }
                }
            }};
        }
        macro_rules! num2 { ($op:tt, $slow:ident) => { nums!(|x, y| Value::Num(x $op y), |vm: &mut Vm, a: &Value, b: &Value| vm.$slow(a, b)) }; }
        macro_rules! int2 {
            (|$a:ident, $b:ident| $e:expr, $slow:ident) => {
                nums!(|x, y| { let ($a, $b) = (super::num::to_int32(x), super::num::to_int32(y)); Value::Num($e as f64) }, |vm: &mut Vm, a: &Value, b: &Value| vm.$slow(a, b))
            };
        }
        macro_rules! cmp { ($op:tt, $f:expr) => { nums!(|x, y| Value::Bool(x $op y), |vm: &mut Vm, a: &Value, b: &Value| $f(vm, a, b).map(Value::Bool)) }; }
        /// Number on top combined with a constant.
        macro_rules! num1 {
            (|$x:ident| $e:expr, $i:expr, $slow:ident) => {
                if let Value::Num(n) = self.top() {
                    let $x = *n;
                    *n = $e;
                } else {
                    let a = self.pop();
                    let r = self.$slow(&a, &Value::Num($i as f64))?;
                    push!(r);
                }
            };
        }
        /// Pops two operands and jumps unless the condition holds.
        macro_rules! branch2 {
            ($t:expr, |$x:ident, $y:ident| $fast:expr, |$a:ident, $b:ident| $slow:expr) => {{
                let n = self.stack.len();
                // SAFETY: as above.
                let both = unsafe {
                    let p = self.stack.as_ptr().add(n - 2);
                    if let (Value::Num($x), Value::Num($y)) = (&*p, &*p.add(1)) { Some($fast) } else { None }
                };
                let r = if let Some(r) = both {
                    unsafe { self.stack.set_len(n - 2) };
                    r
                } else {
                    let $b = self.pop();
                    let $a = self.pop();
                    $slow
                };
                if !r {
                    jump!($t);
                }
            }};
        }
        /// Delivers a finished frame's value to its caller.
        macro_rules! deliver {
            ($v:expr) => {{
                let v = $v;
                if self.frames.len() == stop {
                    return Ok(v);
                }
                self.stack.push(v);
                reload!();
            }};
        }
        macro_rules! room {
            () => {
                if crate::alloc::used() > self.heap.room || self.heap.late && self.native_depth == 1 {
                    self.crowded()?;
                }
            };
        }
        macro_rules! jump {
            ($t:expr) => {{
                let t = $t as usize;
                if t < pc {
                    ticks += 1;
                    if ticks & 0x3f == 0 {
                        room!();
                    }
                    if ticks & 0xff == 0 {
                        self.check_budget()?;
                        if self.native_depth == 1 && self.heap.due() {
                            self.gc();
                        }
                    }
                }
                pc = t;
            }};
        }
        macro_rules! entered {
            () => {{
                reload!();
                ticks += 1;
                if ticks & 0xfff == 0 {
                    self.check_budget()?;
                    room!();
                    if self.native_depth == 1 && self.heap.due() {
                        self.gc();
                    }
                }
            }};
        }
        loop {
            // SAFETY: jumps stay inside the code, which always ends in Return.
            let op = unsafe { (&(*code).ops).get_unchecked(pc) };
            pc += 1;
            self.pc = pc as u32;
            match *op {
                Op::Const(i) => push!(code!().consts[i as usize].clone()),
                Op::Int(i) => push!(Value::Num(i as f64)),
                Op::Undef => push!(Value::Undefined),
                Op::Null => push!(Value::Null),
                Op::True => push!(Value::Bool(true)),
                Op::False => push!(Value::Bool(false)),
                Op::Hole => push!(Value::Empty),
                Op::Pop => self.drop_top(),
                Op::Dup => push!(self.top().clone()),
                Op::Dup2 => {
                    let n = self.stack.len();
                    push!(self.stack[n - 2].clone());
                    push!(self.stack[n - 1].clone());
                }
                Op::Swap => {
                    let n = self.stack.len();
                    self.stack.swap(n - 1, n - 2);
                }
                Op::Rot3 => {
                    let n = self.stack.len();
                    self.stack[n - 3..].rotate_right(1);
                }
                Op::Rot4 => {
                    let n = self.stack.len();
                    self.stack[n - 4..].rotate_right(1);
                }

                Op::GetLoc(i) => push!(self.stack[base + i as usize].clone()),
                Op::GetLoc2(a, b) => {
                    push!(self.stack[base + a as usize].clone());
                    push!(self.stack[base + b as usize].clone());
                }
                Op::GetLocProp(i, k) => {
                    let o = &self.stack[base + i as usize];
                    let v = match o.obj().and_then(|o| o.plain(k)) {
                        Some(v) => v,
                        None => {
                            let o = o.clone();
                            self.get_v(&o, k)?
                        }
                    };
                    push!(v);
                }
                Op::GetThisProp(k) => {
                    let o = &self.stack[base - 1];
                    let v = match o.obj().and_then(|o| o.plain(k)) {
                        Some(v) => v,
                        None => {
                            let o = o.clone();
                            self.get_v(&o, k)?
                        }
                    };
                    push!(v);
                }
                Op::AddInt(i) => num1!(|x| x + i as f64, i, add),
                Op::SubInt(i) => num1!(|x| x - i as f64, i, sub),
                Op::MulInt(i) => num1!(|x| x * i as f64, i, mul),
                Op::ToInt32 => num1!(|x| super::num::to_int32(x) as f64, 0, bit_or),
                Op::AddLoc(i) => {
                    let n = self.stack.len();
                    let (d, s) = self.stack.split_at_mut(n - 1);
                    let r = &d[base + i as usize];
                    if let (Value::Num(x), Value::Num(y)) = (&mut s[0], r) {
                        *x += *y;
                    } else {
                        let b = r.clone();
                        let a = self.pop();
                        let r = match (&a, &b) {
                            (Value::Str(x), Value::Str(y)) => Value::Str(self.concat(x, y)?),
                            _ => self.add(&a, &b)?,
                        };
                        push!(r);
                    }
                }
                Op::SetLoc(i) => {
                    let n = self.stack.len();
                    let (d, s) = self.stack.split_at_mut(n - 1);
                    if let (Value::Num(d), Value::Num(s)) = (&mut d[base + i as usize], &s[0]) {
                        *d = *s;
                        // SAFETY: a number needs no drop.
                        unsafe { self.stack.set_len(n - 1) };
                    } else {
                        let v = self.pop();
                        self.stack[base + i as usize] = v;
                    }
                }
                Op::TeeLoc(i) => {
                    let v = self.top().clone();
                    self.stack[base + i as usize] = v;
                }
                Op::IncLoc(i, d) => {
                    let s = &mut self.stack[base + i as usize];
                    if let Value::Num(n) = s {
                        *n += d as f64;
                    } else {
                        let v = s.clone();
                        let v = self.step(&v, d as i32)?;
                        self.stack[base + i as usize] = v;
                    }
                }
                Op::GetEnv(d, i) => push!(self.env_at(d).d().vars[i as usize].clone()),
                Op::SetEnv(d, i) => {
                    let v = self.pop();
                    self.env_at(d).m().vars[i as usize] = v;
                }
                Op::GetEnvChk(d, i) => {
                    let v = self.env_at(d).d().vars[i as usize].clone();
                    if let Value::Empty = v {
                        return Err(self.tdz(None));
                    }
                    push!(v);
                }
                Op::SetEnvChk(d, i) => {
                    let e = self.env_at(d);
                    if let Value::Empty = e.d().vars[i as usize] {
                        return Err(self.tdz(None));
                    }
                    let v = self.pop();
                    e.m().vars[i as usize] = v;
                }
                Op::NsGet(k) => {
                    let ns = self.pop();
                    let v = match ns.obj() {
                        Some(o) => self.get(o, k)?,
                        None => return Err(self.tdz(Some(k))),
                    };
                    push!(v);
                }
                Op::ToObj => {
                    let v = self.pop();
                    let o = self.to_object(&v)?;
                    push!(Value::Obj(o));
                }
                Op::WithHas(k) => {
                    let o = self.top().obj().unwrap();
                    let mut has = self.has(o, k)?;
                    if has {
                        if let Some(b) = self.get(o, Key::sym_unscopables)?.obj() {
                            has = !self.get(b, k)?.truthy();
                        }
                    }
                    push!(Value::Bool(has));
                }
                Op::ThrowTdz(k) => return Err(self.tdz(Some(k))),
                Op::ThrowConst => return Err(self.type_error("Assignment to constant variable.")),
                Op::GetGlobal(k) => {
                    let v = self.get_global(k)?;
                    match v {
                        Some(v) => push!(v),
                        None => return Err(self.error(self.p.reference_error, &format!("{k} is not defined"))),
                    }
                }
                Op::TypeofGlobal(k) => {
                    let v = self.get_global(k)?.unwrap_or_default();
                    push!(self.type_of(&v));
                }
                Op::SetGlobal(k) => {
                    let v = self.pop();
                    self.set_global(k, v, code!().strict)?;
                }
                Op::DeclVar(k) => {
                    let g = self.global;
                    if !self.has_own(g, k)? {
                        self.define_own(g, k, Prop::data(Value::Undefined, W | E))?;
                    }
                }
                Op::DeclLex(k) => {
                    self.glex.insert(k, (Value::Empty, false));
                }
                Op::InitLex(k, c) => {
                    let v = self.pop();
                    self.glex.insert(k, (v, c));
                }
                Op::GetThis => push!(self.stack[base - 1].clone()),
                Op::GetThisChk => {
                    let v = self.stack[base - 1].clone();
                    if let Value::Empty = v {
                        return Err(self.tdz(Some(Key::k_this)));
                    }
                    push!(v);
                }
                Op::SloppyThis => {
                    let v = &self.stack[base - 1];
                    let v = match v {
                        Value::Obj(_) => continue,
                        Value::Undefined | Value::Null | Value::Empty => Value::Obj(self.global),
                        v => {
                            let v = v.clone();
                            Value::Obj(self.to_object(&v)?)
                        }
                    };
                    self.stack[base - 1] = v;
                }
                Op::SetThis => {
                    let v = self.pop();
                    self.stack[base - 1] = v;
                }
                Op::GetFn => push!(Value::Obj(self.frames.last().unwrap().func)),
                Op::GetNewTarget => push!(self.frames.last().unwrap().new_target.clone()),
                Op::GlobalThis => push!(Value::Obj(self.global)),

                Op::GetProp(k) => {
                    if let Some(v) = self.top().obj().and_then(|o| o.plain(k)) {
                        *self.top() = v;
                        continue;
                    }
                    let o = self.pop();
                    push!(self.get_v(&o, k)?);
                }
                Op::GetMethod(k) => {
                    let o = self.top().clone();
                    let f = match o.obj().and_then(|o| o.plain(k)) {
                        Some(f) => f,
                        None => self.get_v(&o, k)?,
                    };
                    *self.top() = f;
                    push!(o);
                }
                Op::SetProp(k) => {
                    let v = self.pop();
                    let o = self.pop();
                    self.put_v(&o, k, &v, code!().strict)?;
                    push!(v);
                }
                Op::GetIndex => {
                    let k = self.pop();
                    let o = self.pop();
                    push!(self.get_index(&o, &k)?);
                }
                Op::GetIndexMethod => {
                    let k = self.pop();
                    let o = self.pop();
                    let f = self.get_index(&o, &k)?;
                    push!(f);
                    push!(o);
                }
                Op::SetIndex => {
                    let v = self.pop();
                    let k = self.pop();
                    let o = self.pop();
                    if let (Value::Obj(a), Value::Num(n)) = (&o, &k) {
                        if let Kind::Array(e) = &mut a.m().kind {
                            let i = *n as usize;
                            if i as f64 == *n && i < e.len() && a.flags & FROZEN == 0 {
                                e[i] = v.clone();
                                push!(v);
                                continue;
                            }
                        }
                    }
                    if o.is_nullish() {
                        let k = self.brief(&k);
                        return Err(self.type_error(format!("Cannot set properties of {} (setting '{k}')", self.brief(&o))));
                    }
                    let k = self.to_key(&k)?;
                    self.put_v(&o, k, &v, code!().strict)?;
                    push!(v);
                }
                Op::DelProp(k) => {
                    let o = self.pop();
                    let o = self.to_object(&o)?;
                    let r = self.delete(o, k)?;
                    if !r && code!().strict {
                        return Err(self.type_error(format!("Cannot delete property '{k}'")));
                    }
                    push!(Value::Bool(r));
                }
                Op::DelIndex => {
                    let k = self.pop();
                    let k = self.to_key(&k)?;
                    let o = self.pop();
                    let o = self.to_object(&o)?;
                    let r = self.delete(o, k)?;
                    if !r && code!().strict {
                        return Err(self.type_error(format!("Cannot delete property '{k}'")));
                    }
                    push!(Value::Bool(r));
                }
                Op::ToKey => {
                    if !matches!(self.top(), Value::Num(_) | Value::Str(_) | Value::Sym(_)) {
                        let v = self.pop();
                        push!(self.to_key(&v)?.to_value());
                    }
                }
                Op::GetPriv => {
                    let Value::Sym(k) = self.pop() else { unreachable!() };
                    let o = self.pop();
                    let slot = o.obj().and_then(|o| o.props.get(k).map(|p| p.slot.clone()));
                    push!(match slot {
                        Some(Slot::V(v)) => v,
                        Some(Slot::A(a)) if a.0.callable() => self.call(&a.0, &o, &[])?,
                        Some(_) => return Err(self.type_error(format!("'{}' was defined without a getter", private_name(k)))),
                        None => return Err(self.type_error(format!("Cannot read private member {} from an object whose class did not declare it", private_name(k)))),
                    });
                }
                Op::SetPriv => {
                    let v = self.pop();
                    let Value::Sym(k) = self.pop() else { unreachable!() };
                    let o = self.pop();
                    let setter = match o.obj().and_then(|o| o.data().props.get_mut(k)) {
                        Some(Prop { slot: Slot::V(s), flags, .. }) if *flags & W != 0 && *flags & C == 0 => {
                            *s = v.clone();
                            None
                        }
                        Some(Prop { slot: Slot::A(a), .. }) if a.1.callable() => Some(a.1.clone()),
                        _ => return Err(self.type_error(format!("Cannot write private member {}", private_name(k)))),
                    };
                    if let Some(f) = setter {
                        self.call(&f, &o, &[v.clone()])?;
                    }
                    push!(v);
                }
                Op::HasPriv => {
                    let Value::Sym(k) = self.pop() else { unreachable!() };
                    let Some(o) = self.pop().obj() else { return Err(self.type_error("Cannot use 'in' operator on a non-object")) };
                    push!(Value::Bool(o.props.get(k).is_some()));
                }
                Op::NewPriv(k) => push!(Value::Sym(Key::symbol(&JsStr::new(&format!("\u{1}{k}"))))),
                Op::GetSuper => {
                    let k = self.pop();
                    let f = self.pop();
                    let this = self.pop();
                    let k = self.to_key(&k)?;
                    push!(match self.super_base(&f) {
                        Some(p) => self.get_from(p, k, &this)?,
                        None => Value::Undefined,
                    });
                }
                Op::SetSuper => {
                    let v = self.pop();
                    let k = self.pop();
                    let f = self.pop();
                    let this = self.pop();
                    let k = self.to_key(&k)?;
                    if let Some(p) = self.super_base(&f) {
                        self.set_on(p, k, v.clone(), &this)?;
                    }
                    push!(v);
                }

                Op::Add => nums!(|x, y| Value::Num(x + y), |vm: &mut Vm, a: &Value, b: &Value| match (a, b) {
                    (Value::Str(x), Value::Str(y)) => vm.concat(x, y).map(Value::Str),
                    _ => vm.add(a, b),
                }),
                Op::Sub => num2!(-, sub),
                Op::Mul => num2!(*, mul),
                Op::Div => num2!(/, div),
                Op::Mod => nums!(|x, y| Value::Num(super::num::rem(x, y)), |vm: &mut Vm, a: &Value, b: &Value| vm.rem(a, b)),
                Op::Exp => {
                    let b = self.pop();
                    let a = self.pop();
                    push!(self.exp(&a, &b)?);
                }
                Op::BitAnd => int2!(|a, b| a & b, bit_and),
                Op::BitOr => int2!(|a, b| a | b, bit_or),
                Op::BitXor => int2!(|a, b| a ^ b, bit_xor),
                Op::Shl => int2!(|a, b| a.wrapping_shl(b as u32), shl),
                Op::Shr => int2!(|a, b| a.wrapping_shr(b as u32), shr),
                Op::UShr => int2!(|a, b| (a as u32).wrapping_shr(b as u32), ushr),
                Op::Eq => cmp!(==, |vm: &mut Vm, a: &Value, b: &Value| vm.loose_eq(a, b)),
                Op::Ne => cmp!(!=, |vm: &mut Vm, a: &Value, b: &Value| vm.loose_eq(a, b).map(|b| !b)),
                Op::SEq => cmp!(==, |_: &mut Vm, a: &Value, b: &Value| Ok::<_, Value>(a.strict_eq(b))),
                Op::SNe => cmp!(!=, |_: &mut Vm, a: &Value, b: &Value| Ok::<_, Value>(!a.strict_eq(b))),
                Op::Lt => cmp!(<, |vm: &mut Vm, a: &Value, b: &Value| vm.less(a, b, true).map(|r| r == Some(true))),
                Op::Gt => cmp!(>, |vm: &mut Vm, a: &Value, b: &Value| vm.less(b, a, false).map(|r| r == Some(true))),
                Op::Le => cmp!(<=, |vm: &mut Vm, a: &Value, b: &Value| vm.less(b, a, false).map(|r| r == Some(false))),
                Op::Ge => cmp!(>=, |vm: &mut Vm, a: &Value, b: &Value| vm.less(a, b, true).map(|r| r == Some(false))),
                Op::In => {
                    let o = self.pop();
                    let k = self.pop();
                    let Some(o) = o.obj() else { return Err(self.type_error(format!("Cannot use 'in' operator to search for '{}' in {}", self.brief(&k), self.brief(&o)))) };
                    let k = self.to_key(&k)?;
                    push!(Value::Bool(self.has(o, k)?));
                }
                Op::InstanceOf => {
                    let c = self.pop();
                    let v = self.pop();
                    push!(Value::Bool(self.instance_of(&v, &c)?));
                }
                Op::Neg => {
                    let v = self.pop();
                    push!(match self.to_numeric(&v)? {
                        Value::Big(b) => Value::Big(Rc::new(b.neg())),
                        Value::Num(n) => Value::Num(-n),
                        _ => unreachable!(),
                    });
                }
                Op::ToNumeric => {
                    if !matches!(self.top(), Value::Num(_)) {
                        let v = self.pop();
                        push!(self.to_numeric(&v)?);
                    }
                }
                Op::Plus => {
                    if !matches!(self.top(), Value::Num(_)) {
                        let v = self.pop();
                        push!(Value::Num(self.to_number(&v)?));
                    }
                }
                Op::Not => {
                    let t = !self.top().truthy();
                    *self.top() = Value::Bool(t);
                }
                Op::BitNot => {
                    let v = self.pop();
                    push!(match self.to_numeric(&v)? {
                        Value::Big(b) => Value::Big(Rc::new(b.not())),
                        Value::Num(n) => Value::Num(!super::num::to_int32(n) as f64),
                        _ => unreachable!(),
                    });
                }
                Op::Typeof => {
                    let v = self.pop();
                    push!(self.type_of(&v));
                }
                Op::Inc | Op::Dec => {
                    let d = if let Op::Inc = *op { 1 } else { -1 };
                    if let Value::Num(n) = self.top() {
                        *n += d as f64;
                    } else {
                        let v = self.pop();
                        push!(self.step(&v, d)?);
                    }
                }

                Op::Jmp(t) => jump!(t),
                Op::JmpF(t) => {
                    let r = self.top().truthy();
                    self.drop_top();
                    if !r {
                        jump!(t);
                    }
                }
                Op::JmpT(t) => {
                    let r = self.top().truthy();
                    self.drop_top();
                    if r {
                        jump!(t);
                    }
                }
                Op::JmpFKeep(t) => if !self.top().truthy() { pc = t as usize } else { self.pop(); },
                Op::JmpTKeep(t) => if self.top().truthy() { pc = t as usize } else { self.pop(); },
                Op::JmpNotNullishKeep(t) => if !self.top().is_nullish() { pc = t as usize } else { self.pop(); },
                Op::JmpNotUndefKeep(t) => if !self.top().is_undef() { pc = t as usize } else { self.pop(); },
                Op::JmpNullish(t) => {
                    if self.top().is_nullish() {
                        self.pop();
                        pc = t as usize;
                    }
                }
                Op::JmpNullish2(t) => {
                    let n = self.stack.len();
                    if self.stack[n - 2].is_nullish() {
                        self.stack.truncate(n - 2);
                        pc = t as usize;
                    }
                }
                Op::JmpNLt(t) => branch2!(t, |x, y| x < y, |a, b| self.less(&a, &b, true)? == Some(true)),
                Op::JmpLt(t) => {
                    // `branch2` jumps when its condition fails, so the test is inverted.
                    branch2!(t, |x, y| !(x < y), |a, b| self.less(&a, &b, true)? != Some(true))
                }
                Op::JmpNSEq(t) => branch2!(t, |x, y| x == y, |a, b| a.strict_eq(&b)),
                Op::Closure(i) => {
                    let p = code!().protos[i as usize].clone();
                    let mut env = self.env;
                    let own = p.func.self_name;
                    if own {
                        env = Some(self.heap.env(env, 1, Value::Undefined));
                    }
                    let f = self.closure(p, env);
                    if own {
                        env.unwrap().m().vars[0] = Value::Obj(f);
                    }
                    push!(Value::Obj(f));
                }
                Op::Class(i) => {
                    let parent = self.pop();
                    let c = &code!().classes[i as usize];
                    let (pp, fp) = match &parent {
                        Value::Empty => (Some(self.p.object), self.p.function),
                        Value::Null => (None, self.p.function),
                        v if self.is_ctor(v) => {
                            let f = v.obj().unwrap();
                            match self.get(f, Key::prototype)? {
                                Value::Obj(p) => (Some(p), f),
                                Value::Null => (None, f),
                                _ => return Err(self.type_error("Class extends value does not have valid prototype property undefined")),
                            }
                        }
                        v => return Err(self.type_error(format!("Class extends value {} is not a constructor or null", self.brief(v)))),
                    };
                    let proto = self.heap.alloc(pp, Kind::Ordinary);
                    let f = self.closure(c.ctor.clone(), self.env);
                    f.m().proto = Some(fp);
                    f.m().flags |= MATERIALIZED;
                    if let Kind::Function(k) = &mut f.m().kind {
                        k.home = Some(proto);
                        k.name = Some(c.name);
                    }
                    let fm = &mut f.m().props;
                    fm.set(Key::length, Prop::data(Value::Num(c.ctor.func.length as f64), C));
                    fm.set(Key::name, Prop::data(Value::Str(c.name.to_js()), C));
                    fm.set(Key::prototype, Prop::data(Value::Obj(proto), 0));
                    proto.m().props.set(Key::constructor, Prop::data(Value::Obj(f), WC));
                    // Remember the class text for toString.
                    let Kind::Function(own) = &self.frames.last().unwrap().func.kind else { unreachable!() };
                    let text = own.proto.src.text.get(c.text.0 as usize..c.text.1 as usize).unwrap_or("").to_string();
                    fm.set(class_text_key(), Prop::data(Value::from(text), 0));
                    push!(Value::Obj(f));
                    push!(Value::Obj(proto));
                }
                Op::ClassMethod(kind, is_static) => {
                    let f = self.pop();
                    let k = self.pop();
                    let n = self.stack.len();
                    let (ctor, proto) = (self.stack[n - 2].obj().unwrap(), self.stack[n - 1].obj().unwrap());
                    if let (Value::Sym(s), false) = (&k, is_static) {
                        if is_private(*s) {
                            if let Kind::Function(c) = &mut f.obj().unwrap().m().kind {
                                c.home = Some(proto);
                                c.name = Some(Key::new(&private_name(*s)));
                            }
                            let Kind::Function(c) = &mut ctor.m().kind else { unreachable!() };
                            c.fields.push(Field { key: k, kind: Some(kind), init: f });
                            continue;
                        }
                    }
                    self.define_method(if is_static { ctor } else { proto }, &k, f, kind, 0)?;
                }
                Op::ClassField => {
                    let init = self.pop();
                    let key = self.pop();
                    let n = self.stack.len();
                    let (ctor, proto) = (self.stack[n - 2].obj().unwrap(), self.stack[n - 1].obj().unwrap());
                    if let Some(Kind::Function(c)) = init.obj().map(|f| &mut f.data().kind) {
                        c.home = Some(proto);
                    }
                    let Kind::Function(c) = &mut ctor.m().kind else { unreachable!() };
                    c.fields.push(Field { key, kind: None, init });
                }
                Op::DefineField => {
                    let v = self.pop();
                    let k = self.pop();
                    let o = self.top().obj().unwrap();
                    self.define_field(o, &k, v)?;
                }
                Op::NewObj => {
                    let o = self.object();
                    push!(Value::Obj(o));
                }
                Op::NewArr(n) => {
                    let at = self.stack.len() - n as usize;
                    let v = self.stack.split_off(at);
                    push!(self.array(v));
                }
                Op::ArrPush => {
                    let v = self.pop();
                    if let Some(Kind::Array(a)) = self.top().obj().map(|o| &mut o.data().kind) {
                        a.push(v);
                    }
                }
                Op::ArrSpread => {
                    let v = self.pop();
                    let items = self.iterate(&v)?;
                    let had = self.top().obj().map_or(0, |o| o.array().map_or(0, Vec::len));
                    self.reserve_values(had + items.len())?;
                    if let Some(Kind::Array(a)) = self.top().obj().map(|o| &mut o.data().kind) {
                        a.extend(items);
                    }
                }
                Op::InitProp(k) => {
                    let v = self.pop();
                    let o = self.top().obj().unwrap();
                    o.m().props.set(k, Prop::data(v, WEC));
                }
                Op::InitProto => {
                    let v = self.pop();
                    let o = self.top().obj().unwrap();
                    match v {
                        Value::Obj(p) => o.m().proto = Some(p),
                        Value::Null => o.m().proto = None,
                        _ => {}
                    }
                }
                Op::NameFn => {
                    let k = self.stack[self.stack.len() - 2].clone();
                    let k = self.to_key(&k)?;
                    let f = self.top().obj().unwrap();
                    if let Kind::Function(c) = &mut f.data().kind {
                        c.name = Some(k);
                    }
                    // Classes carry their name as a property already.
                    if f.props.get(Key::name).is_some_and(|p| matches!(&p.slot, Slot::V(Value::Str(s)) if s.len() == 0)) {
                        f.m().props.set(Key::name, Prop::data(Value::Str(k.to_js()), C));
                    }
                }
                Op::InitIndex => {
                    let v = self.pop();
                    let k = self.pop();
                    let k = self.to_key(&k)?;
                    let o = self.top().obj().unwrap();
                    o.m().props.set(k, Prop::data(v, WEC));
                }
                Op::InitMethod(kind) => {
                    let f = self.pop();
                    let k = self.pop();
                    let o = self.top().obj().unwrap();
                    self.define_method(o, &k, f, kind, E)?;
                }
                Op::SpreadObj => {
                    let s = self.pop();
                    let o = self.top().obj().unwrap();
                    self.copy_props(o, &s, &[])?;
                }
                Op::ObjRest(n) => {
                    let at = self.stack.len() - n as usize;
                    let keys = self.stack.split_off(at);
                    let keys = keys.iter().map(|k| self.to_key(k)).collect::<R<Vec<Key>>>()?;
                    let s = self.pop();
                    let o = self.object();
                    self.copy_props(o, &s, &keys)?;
                    push!(Value::Obj(o));
                }
                Op::Regex(i) => {
                    let (b, f) = &code!().regexes[i as usize];
                    push!(self.regexp(b, f)?);
                }
                Op::TemplateObj(i) => {
                    let key = (code as usize, i);
                    if !self.templates.contains_key(&key) {
                        let t = &code!().templates[i as usize];
                        let o = self.array(t.cooked.iter().map(|c| c.clone().map_or(Value::Undefined, Value::Str)).collect());
                        let raw = self.array(t.raw.iter().map(|c| Value::Str(c.clone())).collect());
                        let (o, r) = (o.obj().unwrap(), raw.obj().unwrap());
                        o.m().props.set(Key::raw, Prop::data(raw, 0));
                        r.m().flags |= FROZEN | NOT_EXTENSIBLE;
                        o.m().flags |= FROZEN | NOT_EXTENSIBLE;
                        self.templates.insert(key, o);
                    }
                    push!(Value::Obj(self.templates[&key]));
                }
                Op::Concat(n) => {
                    let at = self.stack.len() - n as usize;
                    let mut s = JsStr::ascii(b"");
                    for i in at..self.stack.len() {
                        let v = self.stack[i].clone();
                        let t = self.to_str(&v)?;
                        s = self.concat(&s, &t)?;
                    }
                    self.stack.truncate(at);
                    push!(Value::Str(s));
                }
                Op::CheckObj => {
                    if self.top().is_nullish() {
                        let v = self.pop();
                        return Err(self.type_error(format!("Cannot destructure '{}' as it is {}.", self.brief(&v), self.brief(&v))));
                    }
                }

                Op::Call(n) => {
                    let at = self.stack.len() - n as usize - 2;
                    let f = self.stack[at].obj();
                    match f.map(|f| &f.data().kind) {
                        Some(Kind::Function(_)) => {
                            self.enter(f.unwrap(), n as usize, None)?;
                            entered!();
                        }
                        Some(Kind::Native { .. } | Kind::Bound { .. }) if self.relays(f.unwrap()) => {
                            room!();
                            if self.begin(n as usize)? {
                                entered!();
                            }
                        }
                        Some(Kind::Native { f: nf, .. }) => {
                            room!();
                            let nf = *nf;
                            let nt = std::mem::take(&mut self.new_target);
                            let callee = std::mem::replace(&mut self.callee, f.unwrap());
                            self.native_depth += 1;
                            let r = match n {
                                0 => {
                                    let this = self.pop();
                                    nf(self, &this, &[])
                                }
                                1 => {
                                    let a = [self.pop()];
                                    let this = self.pop();
                                    nf(self, &this, &a)
                                }
                                2 => {
                                    let b = self.pop();
                                    let a = [self.pop(), b];
                                    let this = self.pop();
                                    nf(self, &this, &a)
                                }
                                _ => {
                                    let a = self.stack.split_off(at + 2);
                                    let this = self.pop();
                                    nf(self, &this, &a)
                                }
                            };
                            self.native_depth -= 1;
                            self.callee = callee;
                            self.new_target = nt;
                            *self.top() = r?;
                        }
                        Some(Kind::Bound { .. } | Kind::Proxy(_)) => {
                            let a = self.stack.split_off(at + 2);
                            let this = self.pop();
                            let f = self.pop();
                            push!(self.call(&f, &this, &a)?);
                        }
                        _ => {
                            let t = self.callee_text();
                            return Err(self.type_error(format!("{t} is not a function")));
                        }
                    }
                }
                Op::CallSpread => {
                    room!();
                    let a = self.pop();
                    if !self.stack[self.stack.len() - 2].callable() {
                        let t = self.callee_text();
                        return Err(self.type_error(format!("{t} is not a function")));
                    }
                    let list = a.obj().unwrap();
                    let list = list.array().unwrap();
                    self.reserve_values(list.len())?;
                    self.stack.extend_from_slice(list);
                    if self.begin(list.len())? {
                        entered!();
                    }
                }
                Op::New(n) => {
                    room!();
                    let at = self.stack.len() - n as usize;
                    let f = self.stack[at - 1].clone();
                    if !self.is_ctor(&f) {
                        let t = self.callee_text_new();
                        return Err(self.type_error(format!("{t} is not a constructor")));
                    }
                    if let Kind::Function(_) = &f.obj().unwrap().kind {
                        let o = f.obj().unwrap();
                        let this = self.new_this(o, &f)?;
                        self.stack.insert(at, this);
                        self.enter(o, n as usize, Some(f))?;
                        reload!();
                    } else {
                        let a = self.stack.split_off(at);
                        self.pop();
                        push!(self.construct(&f, &a, &f)?);
                    }
                }
                Op::NewSpread => {
                    room!();
                    let a = self.pop();
                    let f = self.pop();
                    let a = a.obj().unwrap().array().unwrap().clone();
                    push!(self.construct(&f, &a, &f)?);
                }
                Op::SuperCall(n) => {
                    let at = self.stack.len() - n as usize;
                    let a = self.stack.split_off(at);
                    push!(self.super_call(&a)?);
                }
                Op::SuperCallSpread => {
                    let a = self.pop();
                    let a = a.obj().unwrap().array().unwrap().clone();
                    push!(self.super_call(&a)?);
                }
                Op::Return => {
                    let mut v = self.pop();
                    let fr = self.frames.last().unwrap();
                    if fr.construct && !matches!(v, Value::Obj(_)) {
                        v = self.stack[base - 1].clone();
                    }
                    if fr.coro.is_none() {
                        self.stack.truncate(base - 2);
                        let n = self.frames.len();
                        self.frames.truncate(n - 1);
                        self.restore();
                        deliver!(v);
                        continue;
                    }
                    let f = self.leave();
                    if let Some(c) = f.coro {
                        let Kind::Generator(g) = &mut c.m().kind else { unreachable!() };
                        g.state = CoState::Done;
                        self.event = Event::Done;
                        if let (CoKind::Async, Some(p)) = (g.kind, g.promise) {
                            self.resolve(p, v);
                            self.event = Event::Done;
                            v = if f.resumed { Value::Undefined } else { Value::Obj(p) };
                        }
                    }
                    deliver!(v);
                }
                Op::CtorReturn => {
                    let this = self.pop();
                    let v = self.pop();
                    push!(match (v, this) {
                        (v @ Value::Obj(_), _) => v,
                        (Value::Undefined, Value::Empty) => return Err(self.tdz(Some(Key::k_this))),
                        (Value::Undefined, t) => t,
                        _ => return Err(self.type_error("Derived constructors may only return object or undefined")),
                    });
                }
                Op::Throw => return Err(self.pop()),
                Op::PushTry(t) => {
                    let env = self.env;
                    self.frames.last_mut().unwrap().handlers.push(Handler { pc: t, env });
                }
                Op::PopTry => {
                    self.frames.last_mut().unwrap().handlers.pop();
                }
                Op::PushEnv(i) => {
                    let e = self.heap.env_from(self.env, code!().envs[i as usize].clone());
                    self.env = Some(e);
                }
                Op::PopEnv => self.env = self.env.unwrap().d().parent,
                Op::CopyEnv => {
                    let e = self.env.unwrap();
                    self.env = Some(self.heap.env_from(e.d().parent, e.d().vars.clone()));
                }
                Op::MakeArgs => {
                    let f = self.frames.last().unwrap();
                    let (a, func) = (f.args.clone(), f.func);
                    let n = a.len();
                    let o = self.heap.alloc(Some(self.p.object), Kind::Arguments(a));
                    let p = &mut o.m().props;
                    p.set(Key::length, Prop::data(Value::from(n), WC));
                    p.set(Key::sym_iterator, Prop::data(Value::Obj(self.p.array_values), WC));
                    if !code!().strict {
                        p.set(Key::callee, Prop::data(Value::Obj(func), WC));
                    }
                    push!(Value::Obj(o));
                }
                Op::MakeRest(n) => {
                    let a = self.frames.last().unwrap().args.get(n as usize..).unwrap_or(&[]).to_vec();
                    push!(self.array(a));
                }

                Op::IterInit(s) => {
                    let v = self.pop();
                    let (it, next) = self.get_iter(&v)?;
                    self.stack[base + s as usize] = it;
                    self.stack[base + s as usize + 1] = next;
                }
                Op::AsyncIterInit(s) => {
                    let v = self.pop();
                    let f = self.get_v(&v, Key::sym_async_iterator)?;
                    let (it, next) = if f.is_nullish() {
                        self.async_from_sync(&v)?
                    } else {
                        let it = self.call(&f, &v, &[])?;
                        let n = self.get_v(&it, Key::next)?;
                        (it, n)
                    };
                    self.stack[base + s as usize] = it;
                    self.stack[base + s as usize + 1] = next;
                }
                Op::IterNext(s, t) => {
                    let s = base + s as usize;
                    let it = std::mem::take(&mut self.stack[s]);
                    if it.is_undef() {
                        pc = t as usize;
                        continue;
                    }
                    let next = self.stack[s + 1].clone();
                    match self.iter_next(&it, &next)? {
                        Some(v) => {
                            self.stack[s] = it;
                            push!(v);
                        }
                        None => pc = t as usize,
                    }
                }
                Op::IterCall(s) => {
                    let s = base + s as usize;
                    let it = self.stack[s].clone();
                    let next = self.stack[s + 1].clone();
                    push!(self.iter_call(&it, &next, Value::Undefined)?);
                }
                Op::IterUnwrap(t) => {
                    let r = self.pop();
                    let Value::Obj(_) = r else { return Err(self.type_error(format!("Iterator result {} is not an object", self.brief(&r)))) };
                    if self.get_v(&r, Key::done)?.truthy() {
                        pc = t as usize;
                    } else {
                        push!(self.get_v(&r, Key::value)?);
                    }
                }
                Op::IterClose(s) => {
                    let it = std::mem::take(&mut self.stack[base + s as usize]);
                    self.iter_close(&it)?;
                }
                Op::IterCloseAsync(s) => {
                    let it = std::mem::take(&mut self.stack[base + s as usize]);
                    push!(self.iter_close(&it)?);
                }
                Op::IterCloseQuiet(s) => {
                    let it = std::mem::take(&mut self.stack[base + s as usize]);
                    let _ = self.iter_close(&it);
                }
                Op::IterRest(s) => {
                    let s = base + s as usize;
                    let it = std::mem::take(&mut self.stack[s]);
                    let next = self.stack[s + 1].clone();
                    let mut v = vec![];
                    if !it.is_undef() {
                        while let Some(x) = self.iter_next(&it, &next)? {
                            v.push(x);
                        }
                    }
                    push!(self.array(v));
                }
                Op::ForInInit(s) => {
                    let v = self.pop();
                    let keys = if v.is_nullish() { vec![] } else { self.for_in_keys(&v)? };
                    let o = self.heap.alloc(None, Kind::KeyList { obj: v, keys, pos: 0 });
                    self.stack[base + s as usize] = Value::Obj(o);
                }
                Op::ForInNext(s, t) => {
                    let l = self.stack[base + s as usize].obj().unwrap();
                    let mut next = None;
                    loop {
                        let Kind::KeyList { obj, keys, pos } = &mut l.m().kind else { unreachable!() };
                        let Some(k) = keys.get(*pos).copied() else { break };
                        *pos += 1;
                        // Keys removed during the loop are skipped.
                        let alive = match obj.obj() {
                            Some(o) => self.has(o, k)?,
                            None => true,
                        };
                        if alive {
                            next = Some(k);
                            break;
                        }
                    }
                    match next {
                        Some(k) => push!(Value::Str(k.to_js())),
                        None => pc = t as usize,
                    }
                }

                Op::GenStart => {
                    let f = self.frames.last().unwrap();
                    let Kind::Function(c) = &f.func.kind else { unreachable!() };
                    let is_async = c.proto.func.flags.is_async;
                    let default = if is_async { self.p.async_generator } else { self.p.generator };
                    let proto = self.get(f.func, Key::prototype)?.obj().unwrap_or(default);
                    let g = GenState { kind: if is_async { CoKind::AsyncGen } else { CoKind::Gen }, state: CoState::Start, frame: None, stack: vec![], promise: None, queue: VecDeque::new() };
                    let o = self.heap.alloc(Some(proto), Kind::Generator(Box::new(g)));
                    self.frames.last_mut().unwrap().coro = Some(o);
                    self.suspend(CoState::Start);
                    deliver!(Value::Obj(o));
                }
                Op::Await => {
                    let v = self.pop();
                    let p = self.to_promise(v);
                    let mode = self.frames.last().unwrap().mode;
                    let f = self.suspend(CoState::Running);
                    let c = f.coro.unwrap();
                    let Kind::Generator(g) = &mut c.m().kind else { unreachable!() };
                    g.frame.as_mut().unwrap().mode = mode;
                    let result = if f.resumed || g.kind != CoKind::Async { Value::Undefined } else { Value::Obj(g.promise.unwrap()) };
                    self.react(p, Reaction::Await(c));
                    self.event = Event::Await;
                    deliver!(result);
                }
                Op::Yield => {
                    let v = self.pop();
                    self.suspend(CoState::Suspended);
                    self.event = Event::Yield;
                    deliver!(v);
                }
                Op::JmpNotReturn(t) => {
                    let f = self.frames.last_mut().unwrap();
                    if std::mem::replace(&mut f.mode, Mode::Next) != Mode::Return {
                        pc = t as usize;
                    }
                }
                Op::YieldStar(s) => {
                    let v = self.pop();
                    let it = self.stack[base + s as usize].clone();
                    let next = self.stack[base + s as usize + 1].clone();
                    let mode = self.frames.last().unwrap().mode;
                    let r = match mode {
                        Mode::Next => self.iter_call(&it, &next, v)?,
                        m => {
                            let f = self.get_v(&it, if m == Mode::Throw { Key::k_throw } else { Key::k_return })?;
                            if f.is_nullish() {
                                if m == Mode::Throw {
                                    self.iter_close(&it)?;
                                    return Err(self.type_error("The iterator does not provide a 'throw' method"));
                                }
                                self.iter_result(v, true)
                            } else {
                                self.call(&f, &it, &[v])?
                            }
                        }
                    };
                    push!(r);
                }
                Op::YieldStarDone(t) => {
                    let r = self.pop();
                    let Value::Obj(_) = r else { return Err(self.type_error("Iterator result is not an object")) };
                    let done = self.get_v(&r, Key::done)?.truthy();
                    push!(self.get_v(&r, Key::value)?);
                    if done {
                        pc = t as usize;
                    } else {
                        self.frames.last_mut().unwrap().mode = Mode::Next;
                    }
                }
                Op::Import => {
                    let v = self.pop();
                    let s = self.to_str(&v)?.to_string();
                    let Kind::Function(c) = &self.frames.last().unwrap().func.kind else { unreachable!() };
                    let src = c.proto.src.clone();
                    let hook = self.hooks.import;
                    let r = match hook(self, &s, Some(&src)) {
                        Ok(v) => self.to_promise(v),
                        Err(e) => {
                            let p = self.promise();
                            self.reject(p, e);
                            p
                        }
                    };
                    push!(Value::Obj(r));
                }
                Op::ImportMeta => {
                    let Kind::Function(c) = &self.frames.last().unwrap().func.kind else { unreachable!() };
                    let url = c.proto.src.url.to_string();
                    let o = self.object();
                    o.m().props.set(Key::url, Prop::data(Value::from(url), WEC));
                    push!(Value::Obj(o));
                }
            }
        }
    }

    fn callee_text_new(&self) -> String {
        // `new` records its own position: read the operand after it.
        let Some(f) = self.frames.last() else { return "value".into() };
        let Kind::Function(c) = &f.func.kind else { return "value".into() };
        let i = f.code.positions.partition_point(|p| p.0 < self.pc);
        let t = &c.proto.src.text;
        let at = if i > 0 { f.code.positions[i - 1].1 as usize } else { 0 };
        t.get(at..).unwrap_or("").trim_start_matches("new").trim_start().chars().take_while(|c| super::token::is_id_part(*c) || *c == '.').take(60).collect()
    }

    fn closure(&mut self, p: Rc<Proto>, env: Option<Env>) -> Obj {
        self.heap.alloc(Some(self.p.function), Kind::Function(Box::new(Closure { proto: p, env, home: None, fields: vec![], name: None })))
    }
    fn tdz(&mut self, k: Option<Key>) -> Value {
        let k = k.or_else(|| {
            let f = self.frames.last()?;
            f.code.names.iter().find(|n| n.0 + 1 == self.pc).map(|n| n.1)
        });
        let msg = match k {
            Some(Key::k_this) => "Must call super constructor in derived class before accessing 'this' or returning from derived constructor".to_string(),
            Some(k) => format!("Cannot access '{k}' before initialization"),
            None => "Cannot access variable before initialization".into(),
        };
        self.error(self.p.reference_error, &msg)
    }
    /// Where `super.x` looks: the prototype of the method's home object.
    fn super_base(&self, f: &Value) -> Option<Obj> {
        let Kind::Function(c) = &f.obj()?.kind else { return None };
        c.home?.proto
    }
    /// fn newTarget → constructed `this`.
    fn super_call(&mut self, args: &[Value]) -> R {
        let nt = self.pop();
        let f = self.pop().obj().unwrap();
        let Some(parent) = f.proto.filter(|p| self.is_ctor(&Value::Obj(*p))) else { return Err(self.type_error("Super constructor is not a constructor")) };
        let v = self.construct(&parent.into(), args, &nt)?;
        let Value::Obj(o) = v else { return Err(self.type_error("Super constructor did not return an object")) };
        self.init_fields(f, o)?;
        Ok(v)
    }

    // ── iteration ──

    /// Iterator and its `next` method; a hole instead of `next` marks a built-in iterator.
    pub fn get_iter(&mut self, v: &Value) -> R<(Value, Value)> {
        let f = self.get_v(v, Key::sym_iterator)?;
        if !f.callable() {
            return Err(self.type_error(format!("{} is not iterable", self.brief(v))));
        }
        let it = self.call(&f, v, &[])?;
        if it.obj().is_none() {
            return Err(self.type_error("Result of the Symbol.iterator method is not an object"));
        }
        let next = self.get_v(&it, Key::next)?;
        if next.obj() == Some(self.p.iter_next) && matches!(it.obj().unwrap().kind, Kind::Iter { .. }) {
            return Ok((it, Value::Empty));
        }
        Ok((it, next))
    }
    /// Async iterator over a sync one: each value is awaited before delivery.
    fn async_from_sync(&mut self, v: &Value) -> R<(Value, Value)> {
        fn settle(vm: &mut Vm, r: Value) -> R {
            let done = vm.get_v(&r, Key::done)?.truthy();
            let v = vm.get_v(&r, Key::value)?;
            let p = vm.to_promise(v);
            let ful = vm.native_with(1, vec![Value::Bool(done)], |vm, _, a| {
                let done = vm.data_of(0).truthy();
                Ok(vm.iter_result(a.first().cloned().unwrap_or_default(), done))
            });
            let out = vm.promise();
            vm.react(p, Reaction::Then { ful, rej: Value::Undefined, cap: Cap::Promise(out) });
            Ok(out.into())
        }
        let (it, next) = self.get_iter(v)?;
        let n = self.native_with(1, vec![it.clone(), next], |vm, _, a| {
            let (it, next) = (vm.data_of(0), vm.data_of(1));
            let r = vm.iter_call(&it, &next, a.first().cloned().unwrap_or_default())?;
            settle(vm, r)
        });
        let ret = self.native_with(1, vec![it], |vm, _, a| {
            let it = vm.data_of(0);
            let v = a.first().cloned().unwrap_or_default();
            let r = match vm.method_of(&it, Key::k_return)? {
                Some(f) => vm.call(&f, &it, &[v])?,
                None => vm.iter_result(v, true),
            };
            settle(vm, r)
        });
        let o = self.object();
        o.m().props.set(Key::next, Prop::data(n.clone(), WEC));
        o.m().props.set(Key::k_return, Prop::data(ret, WEC));
        Ok((o.into(), n))
    }
    fn iter_call(&mut self, it: &Value, next: &Value, arg: Value) -> R {
        if let Value::Empty = next {
            let r = self.iter_step(it.obj().unwrap())?;
            let done = r.is_none();
            return Ok(self.iter_result(r.unwrap_or_default(), done));
        }
        self.call(next, it, &[arg])
    }
    pub fn iter_next(&mut self, it: &Value, next: &Value) -> R<Option<Value>> {
        if let Value::Empty = next {
            return self.iter_step(it.obj().unwrap());
        }
        let r = self.call(next, it, &[])?;
        if r.obj().is_none() {
            return Err(self.type_error(format!("Iterator result {} is not an object", self.brief(&r))));
        }
        if self.get_v(&r, Key::done)?.truthy() {
            return Ok(None);
        }
        self.get_v(&r, Key::value).map(Some)
    }
    pub fn iter_close(&mut self, it: &Value) -> R {
        if matches!(it, Value::Undefined) || matches!(it.obj().map(|o| &o.data().kind), Some(Kind::Iter { .. })) {
            return Ok(Value::Undefined);
        }
        let f = self.get_v(it, Key::k_return)?;
        if f.is_nullish() { Ok(Value::Undefined) } else { self.call(&f, it, &[]) }
    }
    /// Collects everything an iterable produces.
    pub fn iterate(&mut self, v: &Value) -> R<Vec<Value>> {
        let (it, next) = self.get_iter(v)?;
        if let Some(Kind::Iter { src: Value::Obj(a), pos: 0, kind: IterKind::Values }) = it.obj().map(|o| &o.data().kind) {
            if let Kind::Array(e) = &a.kind {
                return Ok(e.iter().map(|v| v.clone().unhole()).collect());
            }
        }
        let mut out = vec![];
        while let Some(x) = self.iter_next(&it, &next)? {
            if out.len() & 0xffff == 0xffff {
                self.reserve(0)?;
            }
            out.push(x);
        }
        Ok(out)
    }
    /// Advances a built-in iterator.
    pub fn iter_step(&mut self, it: Obj) -> R<Option<Value>> {
        let Kind::Iter { src, pos, kind } = &mut it.m().kind else { return Err(self.type_error("next method called on incompatible receiver")) };
        let kind = *kind;
        let o = match src {
            Value::Str(s) => {
                let i = *pos;
                if i >= s.len() {
                    return Ok(None);
                }
                let v = s.view();
                let pair = (0xd800..0xdc00).contains(&v.at(i)) && i + 1 < s.len() && (0xdc00..0xe000).contains(&v.at(i + 1));
                *pos = i + 1 + pair as usize;
                return Ok(Some(Value::Str(s.slice(i, *pos))));
            }
            Value::Obj(o) => *o,
            _ => return Ok(None),
        };
        if let Kind::Map(t) | Kind::Set(t) = &o.kind {
            while let Some(e) = t.entries.get(*pos) {
                *pos += 1;
                if let Some((k, v)) = e {
                    let is_set = matches!(o.kind, Kind::Set(_));
                    return Ok(Some(match kind {
                        IterKind::Keys => k.clone(),
                        IterKind::Values => if is_set { k.clone() } else { v.clone() },
                        IterKind::Entries => {
                            let e = vec![k.clone(), if is_set { k.clone() } else { v.clone() }];
                            self.array(e)
                        }
                    }));
                }
            }
            *src = Value::Undefined;
            return Ok(None);
        }
        let i = *pos;
        let len = match &o.kind {
            Kind::Array(a) => a.len(),
            Kind::Typed { len, .. } => *len,
            _ => self.length_of(o)?,
        };
        if i >= len {
            *src = Value::Undefined;
            return Ok(None);
        }
        *pos += 1;
        if kind == IterKind::Keys {
            return Ok(Some(Value::from(i)));
        }
        let v = match &o.kind {
            Kind::Array(a) if !matches!(a[i], Value::Empty) => a[i].clone(),
            _ => self.get(o, Key::index(i as u32))?,
        };
        Ok(Some(if kind == IterKind::Entries { self.array(vec![Value::from(i), v]) } else { v }))
    }

    #[inline]
    fn get_global(&mut self, k: Key) -> R<Option<Value>> {
        // Script-level bindings only ever grow, so a miss is cached until one is added.
        let c = &mut self.gcache[k.hash8()];
        if c.0 == k && c.1 == self.glex.len() as u32 {
            if let Some(Prop { slot: Slot::V(v), .. }) = self.global.data().props.get_at(k, &mut c.2) {
                return Ok(Some(v.clone()));
            }
        }
        self.find_global(k)
    }
    fn find_global(&mut self, k: Key) -> R<Option<Value>> {
        if let Some((v, _)) = self.glex.get(&k) {
            if let Value::Empty = v {
                return Err(self.tdz(Some(k)));
            }
            return Ok(Some(v.clone()));
        }
        let g = self.global;
        self.gcache[k.hash8()] = (k, self.glex.len() as u32, 0);
        if let Some(Prop { slot: Slot::V(v), .. }) = g.props.get(k) {
            return Ok(Some(v.clone()));
        }
        if !self.has(g, k)? {
            return Ok((self.hooks.missing)(self, k));
        }
        self.get(g, k).map(Some)
    }
    fn set_global(&mut self, k: Key, v: Value, strict: bool) -> R<()> {
        if let Some((s, c)) = self.glex.get_mut(&k) {
            if let Value::Empty = s {
                return Err(self.tdz(Some(k)));
            }
            if *c {
                return Err(self.type_error("Assignment to constant variable."));
            }
            *s = v;
            return Ok(());
        }
        let g = self.global;
        if strict && !self.has(g, k)? {
            return Err(self.error(self.p.reference_error, &format!("{k} is not defined")));
        }
        self.put_v(&g.into(), k, &v, strict)
    }

    /// True when no native code is on the stack, so collecting is safe.
    pub fn at_rest(&self) -> bool {
        self.native_depth == 0
    }
}

pub fn is_private(k: Key) -> bool {
    k.is_symbol() && k.to_js().as_ascii().is_some_and(|s| s.starts_with('\u{1}'))
}
fn private_name(k: Key) -> String {
    k.to_js().to_string().trim_start_matches('\u{1}').to_string()
}
/// Hidden property holding a class's source text.
pub fn class_text_key() -> Key {
    Key::sym_class_text
}
