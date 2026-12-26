//! ES modules: loading is driven by the embedder, linking and evaluation happen here.

use std::rc::Rc;

use super::ast::{FnFlags, ModuleInfo};
use super::code::{Code, ScopeInfo, Source};
use super::value::*;
use super::vm::{Vm, R};

pub struct Module {
    pub url: String,
    pub info: ModuleInfo,
    pub src: Rc<Source>,
    code: Rc<Code>,
    scope: Rc<ScopeInfo>,
    env: Env,
    pub deps: Vec<Option<u32>>,
    ns: Option<Obj>,
    linked: bool,
    /// Promise of the evaluation, once started.
    pub done: Option<Obj>,
}
impl Module {
    pub fn trace(&self, m: &mut Marker) {
        m.env(Some(self.env));
        self.ns.into_iter().chain(self.done).for_each(|o| m.obj(o));
    }
}

impl Vm {
    /// Parses a module and registers it. Its `info.requests` tell what to load next.
    pub fn add_module(&mut self, url: &str, text: &str, line0: u32) -> R<u32> {
        let id = self.modules.len() as u32;
        let src = Source::new(url, text.into(), line0);
        let (fb, info) = match super::parser::parse_module(&src.text) {
            Ok(x) => x,
            Err(e) => return Err(self.syntax_error(&src, &e)),
        };
        let (code, scope) = super::compile::module(&fb, &info, src.clone()).map_err(|m| self.error(self.p.syntax_error, &m))?;
        let env = self.heap.env_from(None, code.envs[0].clone());
        let deps = vec![None; info.requests.len()];
        self.modules.push(Module { url: url.into(), info, src, code, scope, env, deps, ns: None, linked: false, done: None });
        Ok(id)
    }
    /// A module exporting only `default` (JSON modules).
    pub fn add_value_module(&mut self, url: &str, v: Value) -> R<u32> {
        let id = self.add_module(url, "let v; export { v as default };", 0)?;
        let m = &self.modules[id as usize];
        let i = m.scope.vars[&Key::new("v")].idx as usize;
        m.env.m().vars[i] = v;
        let p = self.promise();
        self.resolve(p, Value::Undefined);
        self.modules[id as usize].done = Some(p);
        Ok(id)
    }

    /// Finds the environment slot behind an export.
    fn resolve_export(&mut self, id: u32, name: Key, seen: &mut Vec<(u32, Key)>) -> Option<Result<(Env, u32), u32>> {
        if seen.contains(&(id, name)) || crate::limits::deep() {
            return None;
        }
        seen.push((id, name));
        let m = &self.modules[id as usize];
        if let Some((_, local)) = m.info.exports.iter().find(|e| e.0 == name) {
            // Re-exported import: follow it to its origin.
            if let Some(&(r, n, _)) = m.info.imports.iter().find(|i| i.2 == *local) {
                let d = m.deps[r]?;
                return if n == Key::star { Some(Err(d)) } else { self.resolve_export(d, n, seen) };
            }
            return m.scope.vars.get(local).map(|v| Ok((m.env, v.idx)));
        }
        if let Some(&(_, r, n)) = m.info.reexports.iter().find(|e| e.0 == name) {
            let d = m.deps[r]?;
            return if n == Key::star { Some(Err(d)) } else { self.resolve_export(d, n, seen) };
        }
        if name == Key::k_default {
            return None;
        }
        let stars: Vec<u32> = m.info.stars.iter().filter_map(|r| m.deps[*r]).collect();
        stars.into_iter().find_map(|d| self.resolve_export(d, name, seen))
    }
    fn export_names(&self, id: u32, seen: &mut Vec<u32>, out: &mut Vec<Key>) {
        if seen.contains(&id) || crate::limits::deep() {
            return;
        }
        let top = seen.is_empty();
        seen.push(id);
        let m = &self.modules[id as usize];
        let own = m.info.exports.iter().map(|e| e.0).chain(m.info.reexports.iter().map(|e| e.0));
        for k in own {
            if !out.contains(&k) && (top || k != Key::k_default) {
                out.push(k);
            }
        }
        m.info.stars.iter().filter_map(|r| m.deps[*r]).for_each(|d| self.export_names(d, seen, out));
    }
    pub fn namespace(&mut self, id: u32) -> Obj {
        if let Some(n) = self.modules[id as usize].ns {
            return n;
        }
        let o = self.heap.alloc(None, Kind::Namespace(FxMap::default()));
        self.modules[id as usize].ns = Some(o);
        let mut names = vec![];
        self.export_names(id, &mut vec![], &mut names);
        names.sort_by_key(|k| k.to_js());
        let mut map = FxMap::default();
        for k in names {
            match self.resolve_export(id, k, &mut vec![]) {
                Some(Ok(slot)) => {
                    map.insert(k, slot);
                }
                Some(Err(d)) => {
                    // `export * as x`: a slot of its own holding the namespace.
                    let ns = self.namespace(d);
                    let e = self.heap.env_from(None, vec![ns.into()]);
                    map.insert(k, (e, 0));
                }
                None => {}
            }
        }
        o.m().kind = Kind::Namespace(map);
        o.m().props.set(Key::sym_to_string_tag, Prop::data(Value::str("Module"), 0));
        o.m().flags |= NOT_EXTENSIBLE;
        o
    }

    fn link(&mut self, id: u32) -> R<()> {
        if std::mem::replace(&mut self.modules[id as usize].linked, true) {
            return Ok(());
        }
        self.check_stack()?;
        for d in self.modules[id as usize].deps.clone().into_iter().flatten() {
            self.link(d)?;
        }
        for i in 0..self.modules[id as usize].info.imports.len() {
            let m = &self.modules[id as usize];
            let (r, name, local) = m.info.imports[i];
            let (env, slot) = (m.env, m.scope.vars[&local].idx);
            let Some(d) = m.deps[r] else { return Err(self.type_error(format!("Failed to load module '{}'", self.modules[id as usize].info.requests[r]))) };
            if name != Key::star && self.resolve_export(d, name, &mut vec![]).is_none() {
                let e = format!("The requested module '{}' does not provide an export named '{name}'", self.modules[id as usize].info.requests[r]);
                return Err(self.error(self.p.syntax_error, &e));
            }
            let ns = self.namespace(d);
            env.m().vars[slot as usize] = ns.into();
        }
        Ok(())
    }

    /// Links and runs a module after its dependencies; the promise settles when it finished.
    pub fn evaluate_module(&mut self, id: u32) -> Obj {
        if let Some(p) = self.modules[id as usize].done {
            return p;
        }
        if let Err(e) = self.link(id).and_then(|_| self.check_stack()) {
            let p = self.promise();
            self.reject(p, e);
            self.modules[id as usize].done = Some(p);
            return p;
        }
        let result = self.promise();
        self.modules[id as usize].done = Some(result);
        let mut waits = vec![];
        for d in self.modules[id as usize].deps.clone().into_iter().flatten() {
            let p = self.evaluate_module(d);
            match &p.kind {
                Kind::Promise(s) if matches!(s.state, PState::Fulfilled(_)) => {}
                Kind::Promise(s) if matches!(s.state, PState::Pending) && self.is_ancestor(d, id) => {}
                _ => waits.push(p),
            }
        }
        self.run_module_after(id, result, waits);
        result
    }
    /// Whether `d` is still pending only because it (transitively) waits for `id`.
    fn is_ancestor(&self, d: u32, id: u32) -> bool {
        let (mut todo, mut seen) = (vec![d], vec![]);
        while let Some(x) = todo.pop() {
            if x == id {
                return true;
            }
            if !seen.contains(&x) {
                seen.push(x);
                todo.extend(self.modules[x as usize].deps.iter().flatten());
            }
        }
        false
    }
    fn run_module_after(&mut self, id: u32, result: Obj, mut waits: Vec<Obj>) {
        let Some(p) = waits.pop() else {
            let m = &self.modules[id as usize];
            let (src, code, env) = (m.src.clone(), m.code.clone(), m.env);
            let f = self.wrap_code(src, code, FnFlags { is_async: true, strict: true, ..Default::default() }, Some(env));
            match self.call(&f.into(), &Value::Undefined, &[]) {
                Ok(v) => {
                    // Synchronous modules settle at once, so importers need not wait.
                    let settled = match v.obj().map(|o| &mut o.data().kind) {
                        Some(Kind::Promise(d)) => {
                            d.handled = true;
                            match &d.state {
                                PState::Fulfilled(_) => Some(Ok(())),
                                PState::Rejected(e) => Some(Err(e.clone())),
                                PState::Pending => None,
                            }
                        }
                        _ => None,
                    };
                    self.rejected.retain(|r| Some(*r) != v.obj());
                    match settled {
                        Some(Ok(())) => self.resolve(result, Value::Undefined),
                        Some(Err(e)) => self.reject(result, e),
                        None => self.resolve(result, v),
                    }
                }
                Err(e) => self.reject(result, e),
            }
            return;
        };
        let mut data = vec![Value::from(id as usize), result.into()];
        data.extend(waits.into_iter().map(Value::Obj));
        let next = self.native_with(0, data, |vm, _, _| {
            let Kind::Native { data, .. } = &vm.callee.kind else { unreachable!() };
            let Value::Num(id) = data[0] else { unreachable!() };
            let (r, w) = (data[1].obj().unwrap(), data[2..].iter().filter_map(Value::obj).collect());
            vm.run_module_after(id as u32, r, w);
            Ok(Value::Undefined)
        });
        let fail = self.native_with(1, vec![result.into()], |vm, _, a| {
            let p = vm.data_of(0).obj().unwrap();
            vm.reject(p, a.first().cloned().unwrap_or_default());
            Ok(Value::Undefined)
        });
        self.react(p, super::vm::Reaction::Then { ful: next, rej: fail, cap: super::vm::Cap::None });
    }
}
