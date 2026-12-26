//! Syntax tree → bytecode.
//!
//! The operand stack is empty between statements: whatever outlives a
//! statement (iterators, pending completions) sits in local slots, so jumps
//! never have to unwind operands.

use std::rc::Rc;

use super::ast::*;
use super::code::*;
use super::value::{FxMap, Key, Value};

type Res<T = ()> = Result<T, String>;

#[derive(Clone, Copy, Debug)]
enum Loc {
    Local(u32),
    /// Index in the environment of the scope that holds the variable.
    Env(u32),
    This,
    Fn,
    NewTarget,
    /// Top level of a classic script.
    Global,
}
struct CVar {
    loc: Loc,
    kind: VarKind,
    /// Its initialization precedes the code being compiled.
    ready: bool,
}
struct CScope {
    vars: FxMap<Name, CVar>,
    env: Option<Rc<ScopeInfo>>,
    /// Switch bodies can jump over initializations.
    switch: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Exit {
    Break(usize),
    Continue(usize),
    Return,
}
enum Ctl {
    Target { labels: Vec<Name>, is_loop: bool, is_switch: bool, brk: Vec<usize>, cont: Vec<usize> },
    Env,
    Try,
    Iter { slot: u32, is_async: bool },
    Finally { kind: u32, val: u32, jumps: Vec<usize>, exits: Vec<Exit> },
}

pub struct Compiler {
    c: Code,
    /// Operations before this index may be jump targets; no fusing across it.
    barrier: usize,
    src: Rc<Source>,
    scopes: Vec<CScope>,
    outer: Option<Rc<ScopeInfo>>,
    ctl: Vec<Ctl>,
    next: u32,
    labels: Vec<Name>,
    flags: FnFlags,
    /// Argument slots usable directly as variables.
    params: FxMap<Name, u32>,
    /// Pending short-circuit jumps of the innermost optional chain.
    chain: Vec<usize>,
    /// Whether a `with` statement surrounds the code.
    with: bool,
}

/// Compiles a function on its first call.
pub fn function(p: &Proto) -> Result<Rc<Code>, String> {
    let fb = super::parser::parse_function(&p.src.text, &p.func).map_err(|e| e.msg)?;
    let mut c = Compiler::new(p.src.clone(), p.scope.clone(), p.func.flags);
    c.body(&fb, None)?;
    Ok(Rc::new(c.c))
}
/// Compiles a classic script.
pub fn script(fb: &FuncBody, src: Rc<Source>) -> Result<Rc<Code>, String> {
    let mut c = Compiler::new(src, None, FnFlags { strict: fb.strict, ..Default::default() });
    let mut vars = FxMap::default();
    for v in &fb.scope {
        if v.kind == VarKind::Var {
            c.op(Op::DeclVar(v.name));
        } else {
            c.op(Op::DeclLex(v.name));
        }
        vars.insert(v.name, CVar { loc: Loc::Global, kind: v.kind, ready: false });
    }
    c.scopes.push(CScope { vars, env: None, switch: false });
    c.c.strict = fb.strict;
    c.fns(&fb.body.fns)?;
    // The value of the last expression statement is the script's result.
    let (last, init) = fb.body.stmts.split_last().map_or((None, &[][..]), |(l, i)| (Some(l), i));
    init.iter().try_for_each(|s| c.stmt(s))?;
    match last {
        Some(Stmt::Expr(e)) => c.expr(e)?,
        Some(s) => {
            c.stmt(s)?;
            c.op(Op::Undef);
        }
        None => c.op(Op::Undef),
    }
    c.op(Op::Return);
    Ok(Rc::new(c.c))
}
/// Compiles a module. Its environment (template 0) is created by the linker.
pub fn module(fb: &FuncBody, info: &ModuleInfo, src: Rc<Source>) -> Result<(Rc<Code>, Rc<ScopeInfo>), String> {
    let mut c = Compiler::new(src, None, FnFlags { strict: true, is_async: true, ..Default::default() });
    c.body(fb, Some(info))?;
    let s = c.scopes[0].env.clone().unwrap();
    Ok((Rc::new(c.c), s))
}

impl Compiler {
    fn new(src: Rc<Source>, outer: Option<Rc<ScopeInfo>>, flags: FnFlags) -> Compiler {
        let mut s = outer.as_ref();
        while s.is_some_and(|i| !i.vars.contains_key(&Key::k_with)) {
            s = s.and_then(|i| i.parent.as_ref());
        }
        let with = s.is_some();
        Compiler { with, c: Code::default(), barrier: 0, src, scopes: vec![], outer, ctl: vec![], next: 0, labels: vec![], flags, params: FxMap::default(), chain: vec![] }
    }

    // ── emission ──

    fn op(&mut self, o: Op) {
        // Fuse with the previous operation unless something jumps in between.
        if self.c.ops.len() > self.barrier {
            use Op::*;
            let fused = match (*self.c.ops.last().unwrap(), o) {
                (GetLoc(a), GetLoc(b)) if a < 1 << 16 && b < 1 << 16 => Some(GetLoc2(a as u16, b as u16)),
                (GetLoc(a), GetProp(k)) if a < 1 << 16 => Some(GetLocProp(a as u16, k)),
                (GetThis, GetProp(k)) => Some(GetThisProp(k)),
                (Int(n), Add) => Some(AddInt(n)),
                (Int(n), Sub) => Some(SubInt(n)),
                (Int(n), Mul) => Some(MulInt(n)),
                (Int(0), BitOr) => Some(ToInt32),
                (GetLoc(a), Add) => Some(AddLoc(a)),
                (GetLoc2(a, b), GetProp(k)) => {
                    *self.c.ops.last_mut().unwrap() = GetLoc(a as u32);
                    self.c.ops.push(GetLocProp(b, k));
                    return;
                }
                (GetLoc2(a, b), Add) => {
                    *self.c.ops.last_mut().unwrap() = GetLoc(a as u32);
                    self.c.ops.push(AddLoc(b as u32));
                    return;
                }
                _ => None,
            };
            if let Some(f) = fused {
                *self.c.ops.last_mut().unwrap() = f;
                let last = self.c.ops.len() as u32 - 1;
                for p in self.c.positions.iter_mut().rev().take_while(|p| p.0 > last) {
                    p.0 = last;
                }
                return;
            }
        }
        self.c.ops.push(o);
    }
    fn at(&mut self, pos: u32) {
        self.c.positions.push((self.c.ops.len() as u32, pos));
    }
    /// Address of the next operation, as a jump target.
    fn here(&mut self) -> u32 {
        self.barrier = self.c.ops.len();
        self.c.ops.len() as u32
    }
    /// Emits a jump to be patched later.
    /// Ends a loop: jumps to `top` while the condition compiled last holds.
    fn loop_back(&mut self, exit: usize, top: u32) {
        let back = match self.c.ops[exit] {
            Op::JmpNLt(_) => Op::JmpLt(top),
            Op::JmpF(_) => Op::JmpT(top),
            _ => {
                self.op(Op::Jmp(top));
                return self.patch(exit);
            }
        };
        self.c.ops[exit] = back;
        self.here();
    }
    fn jump(&mut self, o: Op) -> usize {
        self.op(o);
        self.c.ops.len() - 1
    }
    fn patch(&mut self, i: usize) {
        let to = self.here();
        self.patch_to(i, to);
    }
    fn patch_to(&mut self, i: usize, to: u32) {
        use Op::*;
        match &mut self.c.ops[i] {
            Jmp(t) | JmpF(t) | JmpT(t) | JmpFKeep(t) | JmpTKeep(t) | JmpNotNullishKeep(t) | JmpNotUndefKeep(t) | JmpNullish(t) | JmpNullish2(t) | JmpNLt(t) | JmpLt(t) | JmpNSEq(t) | PushTry(t)
            | IterNext(_, t) | IterUnwrap(t) | ForInNext(_, t) | JmpNotReturn(t) | YieldStarDone(t) => *t = to,
            o => unreachable!("{o:?}"),
        }
    }
    fn constant(&mut self, v: Value) {
        let i = self.c.consts.len();
        self.c.consts.push(v);
        self.op(Op::Const(i as u32));
    }
    fn key_const(&mut self, k: Key) {
        match k.as_index() {
            Some(i) if i < i32::MAX as u32 => self.op(Op::Int(i as i32)),
            _ => self.constant(k.to_value()),
        }
    }
    fn slot(&mut self) -> u32 {
        self.next += 1;
        self.c.nlocals = self.c.nlocals.max(self.next);
        self.next - 1
    }

    // ── scopes ──

    /// Opens a scope; captured variables go to a fresh environment.
    fn enter(&mut self, s: &Scope, switch: bool) -> u32 {
        let saved = self.next;
        self.enter_with(s, switch, None, true);
        if self.scopes.last().unwrap().env.is_some() {
            self.ctl.push(Ctl::Env);
        }
        saved
    }
    fn enter_with(&mut self, s: &Scope, switch: bool, info: Option<&ModuleInfo>, push_env: bool) {
        let mut vars = FxMap::default();
        let (mut tmpl, mut evars) = (vec![], FxMap::default());
        for v in s {
            let import = info.and_then(|m| m.imports.iter().find(|i| i.2 == v.name)).map(|i| i.1).filter(|n| *n != Key::star);
            let loc = if v.captured {
                evars.insert(v.name, EnvVar { idx: tmpl.len() as u32, kind: v.kind, import });
                let unset = v.name == Key::k_this && v.kind == VarKind::Special && self.flags.derived;
                tmpl.push(if unset || matches!(v.kind, VarKind::Let | VarKind::Const | VarKind::Class) { Value::Empty } else { Value::Undefined });
                Loc::Env(tmpl.len() as u32 - 1)
            } else {
                match v.name {
                    Key::k_this if v.kind == VarKind::Special => Loc::This,
                    Key::active_fn => Loc::Fn,
                    Key::new_target => Loc::NewTarget,
                    n => Loc::Local(match self.params.remove(&n) {
                        Some(s) => s,
                        None => self.slot(),
                    }),
                }
            };
            vars.insert(v.name, CVar { loc, kind: v.kind, ready: false });
        }
        let env = (!tmpl.is_empty() || info.is_some()).then(|| {
            self.c.envs.push(tmpl);
            if push_env {
                self.op(Op::PushEnv(self.c.envs.len() as u32 - 1));
            }
            Rc::new(ScopeInfo { vars: evars, parent: self.scope_info() })
        });
        self.scopes.push(CScope { vars, env, switch });
    }
    fn leave(&mut self, saved: u32) {
        if self.scopes.pop().unwrap().env.is_some() {
            self.ctl.pop();
            self.op(Op::PopEnv);
        }
        self.next = saved;
    }
    fn scope_info(&self) -> Option<Rc<ScopeInfo>> {
        self.scopes.iter().rev().find_map(|s| s.env.clone()).or_else(|| self.outer.clone())
    }

    /// Emits a variable read.
    fn load(&mut self, n: Name) {
        self.scoped(n, &[Op::GetProp(n)], |c| c.var(n, None));
    }
    /// Emits a write of the top of the stack (popping it).
    fn store(&mut self, n: Name, init: bool) {
        if init {
            return self.var(n, Some(true));
        }
        self.scoped(n, &[Op::Swap, Op::SetProp(n), Op::Pop], |c| c.var(n, Some(false)));
    }
    /// Emits `hit` for the innermost `with` object that has the name, `miss` when none does.
    fn scoped(&mut self, n: Name, hit: &[Op], miss: impl FnOnce(&mut Self)) {
        if !self.with || matches!(n, Key::k_this | Key::new_target | Key::active_fn | Key::k_with) {
            return miss(self);
        }
        // Where the objects between here and the variable's own scope are.
        let (mut depth, mut found) = (0u16, vec![]);
        let mut own = false;
        for s in self.scopes.iter().rev() {
            own = s.vars.contains_key(&n);
            if own {
                break;
            }
            if let Some(CVar { loc: Loc::Env(i), .. }) = s.vars.get(&Key::k_with) {
                found.push((depth, *i));
            }
            depth += s.env.is_some() as u16;
        }
        let mut s = self.outer.clone().filter(|_| !own);
        while let Some(i) = s.filter(|i| !i.vars.contains_key(&n)) {
            if let Some(v) = i.vars.get(&Key::k_with) {
                found.push((depth, v.idx));
            }
            depth += 1;
            s = i.parent.clone();
        }
        let mut ends = vec![];
        for (d, i) in found {
            self.op(Op::GetEnv(d, i));
            self.op(Op::WithHas(n));
            let j = self.jump(Op::JmpF(0));
            hit.iter().for_each(|o| self.op(*o));
            ends.push(self.jump(Op::Jmp(0)));
            self.patch(j);
            self.op(Op::Pop);
        }
        miss(self);
        ends.into_iter().for_each(|j| self.patch(j));
    }
    fn var(&mut self, n: Name, write: Option<bool>) {
        let init = write == Some(true);
        let mut depth = 0u16;
        for i in (0..self.scopes.len()).rev() {
            let switch = self.scopes[i].switch;
            let Some(v) = self.scopes[i].vars.get_mut(&n) else {
                depth += self.scopes[i].env.is_some() as u16;
                continue;
            };
            let (loc, kind) = (v.loc, v.kind);
            let lexical = matches!(kind, VarKind::Let | VarKind::Const | VarKind::Class);
            let ready = if n == Key::k_this { !self.flags.derived } else { v.ready || !lexical };
            if init {
                v.ready = !switch;
            }
            if write == Some(false) {
                if kind == VarKind::Const || kind == VarKind::Import {
                    return self.op(Op::ThrowConst);
                }
                if kind == VarKind::Special && n != Key::arguments {
                    return self.op(Op::Pop);
                }
            }
            let o = match loc {
                Loc::Local(s) => {
                    if !ready && !init && !switch {
                        return self.op(Op::ThrowTdz(n));
                    }
                    if write.is_some() { Op::SetLoc(s) } else { Op::GetLoc(s) }
                }
                Loc::Env(e) => {
                    self.env_op(n, depth, e, ready || init, write.is_some());
                    if let (None, VarKind::Import) = (write, kind) {
                        if let Some(k) = self.scopes[i].env.as_ref().and_then(|s| s.vars[&n].import) {
                            self.op(Op::NsGet(k));
                        }
                    }
                    return;
                }
                Loc::This if write.is_some() => Op::SetThis,
                Loc::This if self.flags.derived => Op::GetThisChk,
                Loc::This => Op::GetThis,
                Loc::Fn => Op::GetFn,
                Loc::NewTarget => Op::GetNewTarget,
                Loc::Global if init && lexical => Op::InitLex(n, kind == VarKind::Const),
                Loc::Global => return self.global(n, write.is_some()),
            };
            return self.op(o);
        }
        let mut s = self.outer.clone();
        while let Some(i) = s {
            if let Some(v) = i.vars.get(&n) {
                if write.is_some() && matches!(v.kind, VarKind::Const | VarKind::Import) {
                    return self.op(Op::ThrowConst);
                }
                if write == Some(false) && v.kind == VarKind::Special && n != Key::arguments {
                    return self.op(Op::Pop);
                }
                // `this` stays uninitialized until super() returns.
                let safe = matches!(v.kind, VarKind::Var | VarKind::Param | VarKind::Import) || (v.kind == VarKind::Special && n != Key::k_this) || init;
                self.env_op(n, depth, v.idx, safe, write.is_some());
                if let (None, Some(k)) = (write, v.import) {
                    self.op(Op::NsGet(k));
                }
                return;
            }
            depth += 1;
            s = i.parent.clone();
        }
        self.global(n, write.is_some());
    }
    fn env_op(&mut self, n: Name, depth: u16, i: u32, safe: bool, write: bool) {
        if !safe {
            let at = self.c.ops.len() as u32;
            self.c.names.push((at, n));
        }
        self.op(match (write, safe) {
            (false, true) => Op::GetEnv(depth, i),
            (false, false) => Op::GetEnvChk(depth, i),
            (true, true) => Op::SetEnv(depth, i),
            (true, false) => Op::SetEnvChk(depth, i),
        });
    }
    fn global(&mut self, n: Name, write: bool) {
        self.op(match n {
            _ if write => Op::SetGlobal(n),
            Key::k_this => Op::GlobalThis,
            Key::new_target => Op::Undef,
            _ => Op::GetGlobal(n),
        });
    }

    // ── functions ──

    fn proto(&mut self, f: &Rc<Func>) -> Rc<Proto> {
        Rc::new(Proto { func: f.clone(), src: self.src.clone(), scope: self.scope_info(), code: Default::default() })
    }
    fn closure(&mut self, f: &Rc<Func>) {
        let mut p = self.proto(f);
        if f.self_name {
            // The machine adds an environment holding the function itself.
            let v = EnvVar { idx: 0, kind: VarKind::Special, import: None };
            let scope = ScopeInfo { vars: [(f.name, v)].into_iter().collect(), parent: p.scope.clone() };
            p = Rc::new(Proto { func: f.clone(), src: self.src.clone(), scope: Some(Rc::new(scope)), code: Default::default() });
        }
        self.c.protos.push(p);
        self.op(Op::Closure(self.c.protos.len() as u32 - 1));
    }
    fn fns(&mut self, fns: &[(Name, Rc<Func>)]) -> Res {
        for (n, f) in fns {
            self.closure(f);
            self.store(*n, true);
        }
        Ok(())
    }

    fn body(&mut self, fb: &FuncBody, module: Option<&ModuleInfo>) -> Res {
        self.c.strict = fb.strict;
        self.c.nparams = fb.params.len() as u32;
        self.next = self.c.nparams;
        self.c.nlocals = self.next;
        for (i, (p, _)) in fb.params.iter().enumerate() {
            if let Pat::Expr(Expr::Ident(n, _)) = p {
                self.params.insert(*n, i as u32);
            }
        }
        self.enter_with(&fb.scope, false, module, module.is_none());
        self.params.clear();
        let has = |n| fb.scope.iter().find(|v| v.name == n && v.kind == VarKind::Special);
        if let Some(v) = has(Key::k_this) {
            if !fb.strict && !self.flags.arrow {
                self.op(Op::SloppyThis);
            }
            if v.captured && !self.flags.derived {
                self.op(Op::GetThis);
                self.store(v.name, true);
            }
        }
        for (n, o) in [(Key::arguments, Op::MakeArgs), (Key::new_target, Op::GetNewTarget), (Key::active_fn, Op::GetFn)] {
            if let Some(v) = has(n) {
                self.c.needs_args |= n == Key::arguments;
                if v.captured || n == Key::arguments {
                    self.op(o);
                    self.store(n, true);
                }
            }
        }
        for (i, (pat, init)) in fb.params.iter().enumerate() {
            if let (Pat::Expr(Expr::Ident(n, _)), None) = (pat, init) {
                match self.scopes[0].vars[n].loc {
                    Loc::Local(s) if s == i as u32 => continue,
                    _ => {}
                }
            }
            self.op(Op::GetLoc(i as u32));
            if let Some(e) = init {
                let j = self.jump(Op::JmpNotUndefKeep(0));
                self.expr(e)?;
                self.patch(j);
            }
            self.bind(pat, true)?;
        }
        if let Some(r) = &fb.rest {
            self.c.needs_args = true;
            self.op(Op::MakeRest(self.c.nparams));
            self.bind(r, true)?;
        }
        self.fns(&fb.body.fns)?;
        if self.flags.generator {
            self.op(Op::GenStart);
        }
        fb.body.stmts.iter().try_for_each(|s| self.stmt(s))?;
        if !matches!(fb.body.stmts.last(), Some(Stmt::Return(_))) {
            self.op(Op::Undef);
            self.ret();
        }
        Ok(())
    }
    /// Final return, with every enclosing construct already unwound.
    fn ret(&mut self) {
        if self.flags.derived {
            // Unchecked: returning an object without calling super() is legal.
            let depth = self.scopes[1..].iter().filter(|s| s.env.is_some()).count() as u16;
            self.op(match self.scopes[0].vars.get(&Key::k_this).map(|v| v.loc) {
                Some(Loc::Env(i)) => Op::GetEnv(depth, i),
                Some(_) => Op::GetThis,
                None => Op::Hole,
            });
            self.op(Op::CtorReturn);
        }
        self.op(Op::Return);
    }

    // ── statements ──

    fn block(&mut self, s: &Scope, b: &Body) -> Res {
        let saved = self.enter(s, false);
        self.fns(&b.fns)?;
        b.stmts.iter().try_for_each(|s| self.stmt(s))?;
        self.leave(saved);
        Ok(())
    }

    fn target(&mut self, is_loop: bool, is_switch: bool) {
        let labels = std::mem::take(&mut self.labels);
        self.ctl.push(Ctl::Target { labels, is_loop, is_switch, brk: vec![], cont: vec![] });
    }
    fn patch_continue(&mut self) {
        let at = self.here();
        self.patch_continue_to(at);
    }
    fn patch_continue_to(&mut self, at: u32) {
        if let Some(Ctl::Target { cont, .. }) = self.ctl.last_mut() {
            for j in std::mem::take(cont) {
                self.patch_to(j, at);
            }
        }
    }
    fn end_target(&mut self) {
        if let Some(Ctl::Target { brk, .. }) = self.ctl.pop() {
            brk.into_iter().for_each(|j| self.patch(j));
        }
    }

    /// Leaves enclosing constructs until the exit's destination. A pending
    /// `return` value stays on the operand stack.
    fn exit(&mut self, e: Exit) {
        let stop = match e {
            // The iterator guard right above a for-of loop survives `continue`.
            Exit::Continue(i) if matches!(self.ctl.get(i + 1), Some(Ctl::Iter { .. })) => i as isize + 1,
            Exit::Break(i) | Exit::Continue(i) => i as isize,
            Exit::Return => -1,
        };
        let mut i = self.ctl.len() as isize - 1;
        while i > stop {
            match &mut self.ctl[i as usize] {
                Ctl::Target { .. } => {}
                Ctl::Env => self.op(Op::PopEnv),
                Ctl::Try => self.op(Op::PopTry),
                Ctl::Iter { slot, is_async } => {
                    let (s, a) = (*slot, *is_async);
                    self.op(Op::PopTry);
                    if a {
                        self.op(Op::IterCloseAsync(s));
                        self.op(Op::Await);
                        self.op(Op::Pop);
                    } else {
                        self.op(Op::IterClose(s));
                    }
                }
                Ctl::Finally { kind, val, exits, .. } => {
                    let (kind, val) = (*kind, *val);
                    let id = exits.iter().position(|x| *x == e).unwrap_or_else(|| {
                        exits.push(e);
                        exits.len() - 1
                    });
                    if e == Exit::Return {
                        self.op(Op::SetLoc(val));
                    }
                    self.op(Op::PopTry);
                    self.op(Op::Int(id as i32 + 1));
                    self.op(Op::SetLoc(kind));
                    let j = self.jump(Op::Jmp(0));
                    if let Ctl::Finally { jumps, .. } = &mut self.ctl[i as usize] {
                        jumps.push(j);
                    }
                    return;
                }
            }
            i -= 1;
        }
        if e == Exit::Return {
            return self.ret();
        }
        let j = self.jump(Op::Jmp(0));
        let (Exit::Break(t) | Exit::Continue(t)) = e else { unreachable!() };
        if let Ctl::Target { brk, cont, .. } = &mut self.ctl[t] {
            if let Exit::Break(_) = e { brk.push(j) } else { cont.push(j) }
        }
    }

    fn stmt(&mut self, s: &Stmt) -> Res {
        if crate::limits::deep() {
            return Err("Source is nested too deeply".into());
        }
        match s {
            Stmt::Empty => {}
            Stmt::Expr(e) => self.effect(e)?,
            Stmt::Decl(kind, d) => {
                for (pat, init) in d {
                    match init {
                        Some(e) => self.expr(e)?,
                        None if *kind == VarKind::Var => continue,
                        None => self.op(Op::Undef),
                    }
                    self.bind(pat, *kind != VarKind::Var)?;
                }
            }
            Stmt::Class(c) => {
                self.class(c)?;
                self.store(c.name.unwrap(), true);
            }
            Stmt::Return(e) => {
                match e {
                    Some(e) => self.expr(e)?,
                    None => self.op(Op::Undef),
                }
                if self.flags.is_async && self.flags.generator && e.is_some() {
                    self.op(Op::Await);
                }
                self.exit(Exit::Return);
            }
            Stmt::If(c, a, b) => {
                let j = self.cond_jump(c)?;
                self.stmt(a)?;
                match b {
                    Some(b) => {
                        let e = self.jump(Op::Jmp(0));
                        self.patch(j);
                        self.stmt(b)?;
                        self.patch(e);
                    }
                    None => self.patch(j),
                }
            }
            Stmt::Block(s, b) => self.block(s, b)?,
            Stmt::While(c, b) => {
                self.target(true, false);
                let first = self.jump(Op::Jmp(0));
                let top = self.here();
                self.stmt(b)?;
                self.patch_continue();
                self.patch(first);
                let j = self.cond_jump(c)?;
                self.loop_back(j, top);
                self.end_target();
            }
            Stmt::With(o, s, b) => {
                self.expr(o)?;
                self.op(Op::ToObj);
                let saved = self.enter(s, false);
                self.store(Key::k_with, true);
                let outer = std::mem::replace(&mut self.with, true);
                self.stmt(b)?;
                self.with = outer;
                self.leave(saved);
            }
            Stmt::DoWhile(b, c) => {
                self.target(true, false);
                let top = self.here();
                self.stmt(b)?;
                self.patch_continue();
                self.expr(c)?;
                self.op(Op::JmpT(top));
                self.end_target();
            }
            Stmt::For { scope, init, test, update, body } => {
                let labels = std::mem::take(&mut self.labels);
                let saved = self.enter(scope, false);
                let env = self.scopes.last().unwrap().env.is_some();
                match init {
                    ForInit::None => {}
                    ForInit::Expr(e) => self.effect(e)?,
                    ForInit::Decl(k, d) => {
                        for (pat, init) in d {
                            match init {
                                Some(e) => self.expr(e)?,
                                None if *k == VarKind::Var => continue,
                                None => self.op(Op::Undef),
                            }
                            self.bind(pat, *k != VarKind::Var)?;
                        }
                    }
                }
                self.labels = labels;
                self.target(true, false);
                let first = test.as_ref().map(|_| self.jump(Op::Jmp(0)));
                let top = self.here();
                self.stmt(body)?;
                self.patch_continue();
                if env {
                    self.op(Op::CopyEnv);
                }
                if let Some(u) = update {
                    self.effect(u)?;
                }
                if let (Some(t), Some(first)) = (test, first) {
                    self.patch(first);
                    let j = self.cond_jump(t)?;
                    self.loop_back(j, top);
                } else {
                    self.op(Op::Jmp(top));
                }
                self.end_target();
                self.leave(saved);
            }
            Stmt::ForEach { scope, kind, target, obj, of, is_await, body } => self.for_each(scope, *kind, target, obj, *of, *is_await, body)?,
            Stmt::Break(l) => {
                let i = self.ctl.iter().rposition(|c| match (c, l) {
                    (Ctl::Target { labels, .. }, Some(l)) => labels.contains(l),
                    (Ctl::Target { is_loop, is_switch, .. }, None) => *is_loop || *is_switch,
                    _ => false,
                });
                self.exit(Exit::Break(i.ok_or("Illegal break statement")?));
            }
            Stmt::Continue(l) => {
                let i = self.ctl.iter().rposition(|c| matches!(c, Ctl::Target { labels, is_loop: true, .. } if l.is_none_or(|l| labels.contains(&l))));
                self.exit(Exit::Continue(i.ok_or("Illegal continue statement")?));
            }
            Stmt::Throw(e, pos) => {
                self.expr(e)?;
                self.at(*pos);
                self.op(Op::Throw);
            }
            Stmt::Try { block, catch, finally } => self.try_(block, catch.as_ref(), finally.as_ref())?,
            Stmt::Switch(d, scope, fns, cases) => {
                let saved = self.next;
                self.expr(d)?;
                let v = self.slot();
                self.op(Op::SetLoc(v));
                self.target(false, true);
                let inner = self.enter(scope, true);
                self.fns(fns)?;
                let mut jumps = vec![];
                for (t, _) in cases {
                    let Some(t) = t else {
                        jumps.push(0);
                        continue;
                    };
                    self.op(Op::GetLoc(v));
                    self.expr(t)?;
                    let no = self.jump(Op::JmpNSEq(0));
                    jumps.push(self.jump(Op::Jmp(0)));
                    self.patch(no);
                }
                let none = self.jump(Op::Jmp(0));
                let mut default = None;
                for ((t, body), j) in cases.iter().zip(jumps) {
                    if t.is_some() { self.patch(j) } else { default = Some(self.here()) }
                    body.iter().try_for_each(|s| self.stmt(s))?;
                }
                let end = self.here();
                self.patch_to(none, default.unwrap_or(end));
                self.leave(inner);
                self.end_target();
                self.next = saved;
            }
            Stmt::Labeled(l, b) => {
                self.labels.push(*l);
                if matches!(**b, Stmt::For { .. } | Stmt::ForEach { .. } | Stmt::While(..) | Stmt::DoWhile(..) | Stmt::Labeled(..)) {
                    self.stmt(b)?;
                    self.labels.clear();
                } else {
                    self.target(false, false);
                    self.stmt(b)?;
                    self.end_target();
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn for_each(&mut self, scope: &Scope, kind: Option<VarKind>, target: &Pat, obj: &Expr, of: bool, is_await: bool, body: &Stmt) -> Res {
        let labels = std::mem::take(&mut self.labels);
        let saved = self.next;
        self.expr(obj)?;
        let slot = self.slot();
        self.slot();
        self.op(match (of, is_await) {
            (false, _) => Op::ForInInit(slot),
            (true, false) => Op::IterInit(slot),
            (true, true) => Op::AsyncIterInit(slot),
        });
        let guard = of.then(|| self.jump(Op::PushTry(0)));
        self.labels = labels;
        self.target(true, false);
        let top = self.here();
        let done = if !of {
            self.jump(Op::ForInNext(slot as u16, 0))
        } else if is_await {
            self.op(Op::IterCall(slot));
            self.op(Op::Await);
            self.jump(Op::IterUnwrap(0))
        } else {
            self.jump(Op::IterNext(slot as u16, 0))
        };
        if of {
            self.ctl.push(Ctl::Iter { slot, is_async: is_await });
        }
        let inner = self.enter(scope, false);
        self.bind(target, kind.is_some_and(|k| k != VarKind::Var))?;
        self.stmt(body)?;
        self.leave(inner);
        if of {
            self.ctl.pop();
        }
        self.patch_continue_to(top);
        self.op(Op::Jmp(top));
        if let Some(g) = guard {
            self.patch(g);
            self.op(Op::IterCloseQuiet(slot));
            self.op(Op::Throw);
        }
        self.patch(done);
        if of {
            self.op(Op::PopTry);
        }
        self.end_target();
        self.next = saved;
        Ok(())
    }
    fn try_(&mut self, block: &(Scope, Body), catch: Option<&(Scope, Option<Pat>, Body)>, finally: Option<&(Scope, Body)>) -> Res {
        let saved = self.next;
        let fin = finally.map(|_| {
            let (kind, val) = (self.slot(), self.slot());
            let j = self.jump(Op::PushTry(0));
            self.ctl.push(Ctl::Finally { kind, val, jumps: vec![], exits: vec![] });
            (kind, val, j)
        });
        if let Some((scope, pat, body)) = catch {
            let j = self.jump(Op::PushTry(0));
            self.ctl.push(Ctl::Try);
            self.block(&block.0, &block.1)?;
            self.ctl.pop();
            self.op(Op::PopTry);
            let end = self.jump(Op::Jmp(0));
            self.patch(j);
            let s = self.enter(scope, false);
            match pat {
                Some(p) => self.bind(p, true)?,
                None => self.op(Op::Pop),
            }
            self.fns(&body.fns)?;
            body.stmts.iter().try_for_each(|s| self.stmt(s))?;
            self.leave(s);
            self.patch(end);
        } else {
            self.block(&block.0, &block.1)?;
        }
        if let (Some((kind, val, handler)), Some((s, b))) = (fin, finally) {
            let Some(Ctl::Finally { jumps, exits, .. }) = self.ctl.pop() else { unreachable!() };
            self.op(Op::PopTry);
            self.op(Op::Int(0));
            self.op(Op::SetLoc(kind));
            let normal = self.jump(Op::Jmp(0));
            self.patch(handler);
            self.op(Op::SetLoc(val));
            self.op(Op::Int(-1));
            self.op(Op::SetLoc(kind));
            self.patch(normal);
            jumps.into_iter().for_each(|j| self.patch(j));
            self.block(s, b)?;
            let test = |c: &mut Self, id: i32| {
                c.op(Op::GetLoc(kind));
                c.op(Op::Int(id));
                c.jump(Op::JmpNSEq(0))
            };
            let j = test(self, -1);
            self.op(Op::GetLoc(val));
            self.op(Op::Throw);
            self.patch(j);
            for (i, e) in exits.into_iter().enumerate() {
                let j = test(self, i as i32 + 1);
                if e == Exit::Return {
                    self.op(Op::GetLoc(val));
                }
                self.exit(e);
                self.patch(j);
            }
        }
        self.next = saved;
        Ok(())
    }

    // ── patterns ──

    /// Binds the value on top of the stack to a pattern, popping it.
    fn bind(&mut self, p: &Pat, init: bool) -> Res {
        if crate::limits::deep() {
            return Err("Source is nested too deeply".into());
        }
        match p {
            Pat::Expr(Expr::Ident(n, _)) => self.store(*n, init),
            Pat::Expr(e) => {
                // Evaluate the target below the value, then store.
                match e {
                    Expr::Member(o, k, pos, _) => {
                        self.expr(o)?;
                        self.op(Op::Swap);
                        self.at(*pos);
                        self.op(Op::SetProp(*k));
                    }
                    Expr::Index(o, k, pos, _) => {
                        self.expr(o)?;
                        self.expr(k)?;
                        // v o k → o k v
                        self.op(Op::Rot3);
                        self.op(Op::Rot3);
                        self.at(*pos);
                        self.op(Op::SetIndex);
                    }
                    Expr::Private(o, n, _) => {
                        self.expr(o)?;
                        self.load(*n);
                        self.op(Op::Rot3);
                        self.op(Op::Rot3);
                        self.op(Op::SetPriv);
                    }
                    Expr::SuperMember(k) => {
                        let t = self.slot();
                        self.op(Op::SetLoc(t));
                        self.super_ref(k)?;
                        self.op(Op::GetLoc(t));
                        self.op(Op::SetSuper);
                    }
                    _ => return Err("Invalid destructuring assignment target".into()),
                }
                self.op(Op::Pop);
            }
            Pat::Array(items, rest) => {
                let saved = self.next;
                let s = self.slot();
                self.slot();
                self.op(Op::IterInit(s));
                for i in items {
                    // Exhausted iterators keep yielding undefined.
                    let j = self.jump(Op::IterNext(s as u16, 0));
                    let e = self.jump(Op::Jmp(0));
                    self.patch(j);
                    self.op(Op::Undef);
                    self.patch(e);
                    match i {
                        Some((p, d)) => {
                            self.default(d.as_ref())?;
                            self.bind(p, init)?;
                        }
                        None => self.op(Op::Pop),
                    }
                }
                match rest {
                    Some(r) => {
                        self.op(Op::IterRest(s));
                        self.bind(r, init)?;
                    }
                    None => self.op(Op::IterClose(s)),
                }
                self.next = saved;
            }
            Pat::Object(props, rest) => {
                let saved = self.next;
                self.op(Op::CheckObj);
                let s = self.slot();
                self.op(Op::SetLoc(s));
                let mut keys = vec![];
                for (k, p, d) in props {
                    match k {
                        PropName::Key(k) => {
                            self.op(Op::GetLoc(s));
                            self.op(Op::GetProp(*k));
                        }
                        PropName::Computed(e) => {
                            self.expr(e)?;
                            self.op(Op::ToKey);
                            let t = self.slot();
                            self.op(Op::SetLoc(t));
                            keys.push(t);
                            self.op(Op::GetLoc(s));
                            self.op(Op::GetLoc(t));
                            self.op(Op::GetIndex);
                        }
                        PropName::Private(_) => return Err("Unexpected private name".into()),
                    }
                    self.default(d.as_ref())?;
                    self.bind(p, init)?;
                }
                if let Some(r) = rest {
                    self.op(Op::GetLoc(s));
                    let mut keys = keys.into_iter();
                    for (k, ..) in props {
                        match k {
                            PropName::Key(k) => self.key_const(*k),
                            _ => self.op(Op::GetLoc(keys.next().unwrap())),
                        }
                    }
                    self.op(Op::ObjRest(props.len() as u32));
                    self.bind(r, init)?;
                }
                self.next = saved;
            }
        }
        Ok(())
    }
    fn default(&mut self, d: Option<&Expr>) -> Res {
        if let Some(d) = d {
            let j = self.jump(Op::JmpNotUndefKeep(0));
            self.expr(d)?;
            self.patch(j);
        }
        Ok(())
    }

    // ── classes ──

    fn class(&mut self, c: &Class) -> Res {
        let saved = self.enter(&c.scope, false);
        for v in &c.scope {
            if Some(v.name) != c.name {
                self.op(Op::NewPriv(v.name));
                self.store(v.name, true);
            }
        }
        match &c.parent {
            Some(p) => self.expr(p)?,
            None => self.op(Op::Hole),
        }
        let ctor = match &c.ctor {
            Some(f) => self.proto(f),
            None => {
                // Synthesized constructors come from their own tiny source text.
                let text = if c.parent.is_some() { "(...a){super(...a)}" } else { "(){}" };
                let flags = FnFlags { strict: true, method: true, class_ctor: true, derived: c.parent.is_some(), ..Default::default() };
                let func = Func { name: c.infer, self_name: false, flags, start: 0, end: text.len() as u32, text: 0, length: 0, #[cfg(test)] refs: Box::new([]) };
                Rc::new(Proto { func: Rc::new(func), src: Source::new(&self.src.url, text.into(), 0), scope: None, code: Default::default() })
            }
        };
        self.c.classes.push(ClassInfo { ctor, text: c.text, name: c.infer });
        self.op(Op::Class(self.c.classes.len() as u32 - 1));
        for m in &c.members {
            match m {
                Member::Method { kind, is_static, name, func } => {
                    self.prop_key(name)?;
                    self.closure(func);
                    self.op(Op::ClassMethod(*kind, *is_static));
                }
                Member::Field { is_static: false, name, init } => {
                    self.prop_key(name)?;
                    match init {
                        Some(f) => self.closure(f),
                        None => self.op(Op::Undef),
                    }
                    self.op(Op::ClassField);
                }
                _ => {}
            }
        }
        self.op(Op::Pop);
        if let Some(n) = c.name {
            self.op(Op::Dup);
            self.store(n, true);
        }
        let this = self.slot();
        self.op(Op::TeeLoc(this));
        for m in &c.members {
            let f = match m {
                Member::Field { is_static: true, name, init } => {
                    self.prop_key(name)?;
                    init.as_ref()
                }
                Member::StaticBlock(f) => Some(f),
                _ => continue,
            };
            let field = matches!(m, Member::Field { .. });
            match f {
                Some(f) => {
                    self.closure(f);
                    self.op(Op::GetLoc(this));
                    self.op(Op::Call(0));
                }
                None => self.op(Op::Undef),
            }
            self.op(if field { Op::DefineField } else { Op::Pop });
        }
        self.leave(saved);
        Ok(())
    }
    fn prop_key(&mut self, n: &PropName) -> Res {
        match n {
            PropName::Key(k) => self.key_const(*k),
            PropName::Computed(e) => {
                self.expr(e)?;
                self.op(Op::ToKey);
            }
            PropName::Private(n) => self.load(*n),
        }
        Ok(())
    }

    // ── expressions ──

    /// Evaluates for side effects only.
    fn effect(&mut self, e: &Expr) -> Res {
        if crate::limits::deep() {
            return Err("Source is nested too deeply".into());
        }
        match e {
            Expr::Update { inc, target, .. } => {
                if let Expr::Ident(n, _) = **target {
                    if let Some(s) = self.plain_local(n) {
                        self.op(Op::IncLoc(s, if *inc { 1 } else { -1 }));
                        return Ok(());
                    }
                }
            }
            Expr::Assign(AssignOp::Set, t, v) => {
                if let Pat::Expr(Expr::Ident(n, pos)) = &**t {
                    self.expr(v)?;
                    self.at(*pos);
                    self.store(*n, false);
                    return Ok(());
                }
            }
            Expr::Seq(v) => return v.iter().try_for_each(|e| self.effect(e)),
            Expr::Paren(e) => return self.effect(e),
            Expr::Logical(op, a, b) if *op != LogOp::Nullish => {
                self.expr(a)?;
                let j = self.jump(if *op == LogOp::And { Op::JmpF(0) } else { Op::JmpT(0) });
                self.effect(b)?;
                self.patch(j);
                return Ok(());
            }
            Expr::Cond(c, a, b) => {
                let j = self.cond_jump(c)?;
                self.effect(a)?;
                let e = self.jump(Op::Jmp(0));
                self.patch(j);
                self.effect(b)?;
                self.patch(e);
                return Ok(());
            }
            _ => {}
        }
        self.expr(e)?;
        self.op(Op::Pop);
        Ok(())
    }
    fn plain_local(&self, n: Name) -> Option<u32> {
        if self.with {
            return None;
        }
        let v = self.scopes.iter().rev().find_map(|s| s.vars.get(&n))?;
        match v.loc {
            Loc::Local(s) if v.kind == VarKind::Var || v.kind == VarKind::Param || (v.kind == VarKind::Let && v.ready) => Some(s),
            _ => None,
        }
    }

    /// Emits a test and returns the jump taken when it fails.
    fn cond_jump(&mut self, e: &Expr) -> Res<usize> {
        match e {
            Expr::Unary(UnOp::Not, x) => {
                self.expr(x)?;
                return Ok(self.jump(Op::JmpT(0)));
            }
            Expr::Binary(op @ (BinOp::Lt | BinOp::SEq), a, b) => {
                self.expr(a)?;
                self.expr(b)?;
                return Ok(self.jump(if *op == BinOp::Lt { Op::JmpNLt(0) } else { Op::JmpNSEq(0) }));
            }
            _ => {}
        }
        self.expr(e)?;
        Ok(self.jump(Op::JmpF(0)))
    }

    fn exprs(&mut self, v: &[Expr]) -> Res {
        v.iter().try_for_each(|e| self.expr(e))
    }
    /// Pushes arguments; true when they were gathered into one array.
    fn args(&mut self, v: &[Expr]) -> Res<bool> {
        if !v.iter().any(|e| matches!(e, Expr::Spread(_))) {
            self.exprs(v)?;
            return Ok(false);
        }
        self.op(Op::NewArr(0));
        for e in v {
            if let Expr::Spread(e) = e {
                self.expr(e)?;
                self.op(Op::ArrSpread);
            } else {
                self.expr(e)?;
                self.op(Op::ArrPush);
            }
        }
        Ok(true)
    }

    fn super_ref(&mut self, k: &PropName) -> Res {
        self.load(Key::k_this);
        self.load(Key::active_fn);
        self.prop_key(k)
    }

    /// Pushes `f this` for a call.
    fn callee(&mut self, f: &Expr) -> Res {
        match f {
            Expr::Member(o, k, pos, opt) => {
                self.expr(o)?;
                self.opt(*opt, false);
                self.at(*pos);
                self.op(Op::GetMethod(*k));
            }
            Expr::Index(o, k, pos, opt) => {
                self.expr(o)?;
                self.opt(*opt, false);
                self.expr(k)?;
                self.at(*pos);
                self.op(Op::GetIndexMethod);
            }
            Expr::Private(o, n, opt) => {
                self.expr(o)?;
                self.opt(*opt, false);
                self.op(Op::Dup);
                self.load(*n);
                self.op(Op::GetPriv);
                self.op(Op::Swap);
            }
            Expr::SuperMember(k) => {
                self.super_ref(k)?;
                self.op(Op::GetSuper);
                self.load(Key::k_this);
            }
            Expr::Paren(e) if matches!(**e, Expr::Member(..) | Expr::Index(..) | Expr::Private(..)) => self.callee(e)?,
            Expr::Paren(e) if matches!(**e, Expr::Chain(_)) => {
                let Expr::Chain(c) = &**e else { unreachable!() };
                let saved = std::mem::take(&mut self.chain);
                self.callee(c)?;
                let e = self.jump(Op::Jmp(0));
                for j in std::mem::replace(&mut self.chain, saved) {
                    self.patch(j);
                }
                self.op(Op::Undef);
                self.op(Op::Undef);
                self.patch(e);
            }
            Expr::Ident(n, pos) if self.with => {
                let (n, pos) = (*n, *pos);
                self.scoped(n, &[Op::GetMethod(n)], |c| {
                    c.at(pos);
                    c.var(n, None);
                    c.op(Op::Undef);
                });
            }
            _ => {
                self.expr(f)?;
                self.op(Op::Undef);
            }
        }
        Ok(())
    }
    fn opt(&mut self, opt: bool, pair: bool) {
        if opt {
            let j = self.jump(if pair { Op::JmpNullish2(0) } else { Op::JmpNullish(0) });
            self.chain.push(j);
        }
    }

    fn expr(&mut self, e: &Expr) -> Res {
        if crate::limits::deep() {
            return Err("Source is nested too deeply".into());
        }
        match e {
            Expr::Num(n) => {
                if *n as i32 as f64 == *n && (*n != 0.0 || n.is_sign_positive()) {
                    self.op(Op::Int(*n as i32));
                } else {
                    self.constant(Value::Num(*n));
                }
            }
            Expr::Str(s) => self.constant(Value::Str(s.clone())),
            Expr::Big(b) => self.constant(Value::Big(Rc::new(b.clone()))),
            Expr::Bool(b) => self.op(if *b { Op::True } else { Op::False }),
            Expr::Null => self.op(Op::Null),
            Expr::Undefined => self.op(Op::Undef),
            Expr::Ident(n, pos) => {
                self.at(*pos);
                self.load(*n);
            }
            Expr::This => self.load(Key::k_this),
            Expr::NewTarget => self.load(Key::new_target),
            Expr::Regex(b, f) => {
                self.c.regexes.push((super::value::JsStr::new(b), super::value::JsStr::new(f)));
                self.op(Op::Regex(self.c.regexes.len() as u32 - 1));
            }
            Expr::Template(s, e) => {
                let mut n = 0;
                for (i, s) in s.iter().enumerate() {
                    if s.len() > 0 {
                        self.constant(Value::Str(s.clone()));
                        n += 1;
                    }
                    if let Some(e) = e.get(i) {
                        self.expr(e)?;
                        n += 1;
                    }
                }
                self.op(Op::Concat(n));
            }
            Expr::Tagged(t, s, e, pos) => {
                self.callee(t)?;
                self.c.templates.push(s.clone());
                self.op(Op::TemplateObj(self.c.templates.len() as u32 - 1));
                self.exprs(e)?;
                self.at(*pos);
                self.op(Op::Call(e.len() as u32 + 1));
            }
            Expr::Array(v) => {
                let plain = v.iter().take_while(|e| !matches!(e, Some(Expr::Spread(_)))).count();
                // Long literals are built in chunks to keep the stack short.
                for (i, e) in v[..plain].iter().enumerate() {
                    match e {
                        Some(e) => self.expr(e)?,
                        None => self.op(Op::Hole),
                    }
                    if i == 255 {
                        self.op(Op::NewArr(256));
                    } else if i > 255 {
                        self.op(Op::ArrPush);
                    }
                }
                if plain < 256 {
                    self.op(Op::NewArr(plain as u32));
                }
                for e in &v[plain..] {
                    match e {
                        Some(Expr::Spread(e)) => {
                            self.expr(e)?;
                            self.op(Op::ArrSpread);
                            continue;
                        }
                        Some(e) => self.expr(e)?,
                        None => self.op(Op::Hole),
                    }
                    self.op(Op::ArrPush);
                }
            }
            Expr::Spread(_) => return Err("Unexpected spread".into()),
            Expr::Object(props) => {
                self.op(Op::NewObj);
                for p in props {
                    match p {
                        ObjProp::Value(PropName::Key(Key::proto), e) if !matches!(e, Expr::Ident(Key::proto, _)) => {
                            self.expr(e)?;
                            self.op(Op::InitProto);
                        }
                        ObjProp::Value(PropName::Key(k), e) => {
                            self.expr(e)?;
                            self.op(Op::InitProp(*k));
                        }
                        ObjProp::Value(k, e) => {
                            self.prop_key(k)?;
                            self.expr(e)?;
                            if matches!(e, Expr::Func(f) if f.name == Key::empty) || matches!(e, Expr::Class(c) if c.infer == Key::empty) {
                                self.op(Op::NameFn);
                            }
                            self.op(Op::InitIndex);
                        }
                        ObjProp::Method(kind, k, f) => {
                            self.prop_key(k)?;
                            self.closure(f);
                            self.op(Op::InitMethod(*kind));
                        }
                        ObjProp::Spread(e) => {
                            self.expr(e)?;
                            self.op(Op::SpreadObj);
                        }
                        ObjProp::CoverInit(..) => return Err("Invalid shorthand property initializer".into()),
                    }
                }
            }
            Expr::Func(f) => self.closure(f),
            Expr::Class(c) => self.class(c)?,
            Expr::Unary(op, x) => match op {
                UnOp::Typeof => {
                    if let Expr::Ident(n, _) = **x {
                        self.scoped(n, &[Op::GetProp(n), Op::Typeof], |c| {
                            c.var(n, None);
                            match c.c.ops.last_mut() {
                                Some(o @ Op::GetGlobal(_)) => *o = Op::TypeofGlobal(n),
                                _ => c.op(Op::Typeof),
                            }
                        });
                        return Ok(());
                    } else {
                        self.expr(x)?;
                    }
                    self.op(Op::Typeof);
                }
                UnOp::Delete => return self.delete(x),
                UnOp::Void => {
                    self.effect(x)?;
                    self.op(Op::Undef);
                }
                _ => {
                    self.expr(x)?;
                    self.op(match op {
                        UnOp::Neg => Op::Neg,
                        UnOp::Plus => Op::Plus,
                        UnOp::Not => Op::Not,
                        _ => Op::BitNot,
                    });
                }
            },
            Expr::Update { inc, prefix, target, pos } => {
                let step = if *inc { Op::Inc } else { Op::Dec };
                let n = self.reference(target, true, *pos)?;
                if *prefix {
                    self.op(step);
                } else {
                    self.op(Op::ToNumeric);
                    self.op(Op::Dup);
                    // Tuck the old value under the reference.
                    match n {
                        0 => {}
                        1 => self.op(Op::Rot3),
                        2 => self.op(Op::Rot4),
                        _ => {
                            let t = self.slot();
                            self.op(Op::SetLoc(t));
                            self.op(step);
                            self.put(target, *pos)?;
                            self.op(Op::Pop);
                            self.op(Op::GetLoc(t));
                            return Ok(());
                        }
                    }
                    self.op(step);
                    self.put(target, *pos)?;
                    self.op(Op::Pop);
                    return Ok(());
                }
                self.put(target, *pos)?;
            }
            Expr::Binary(op, a, b) => {
                self.expr(a)?;
                self.expr(b)?;
                self.op(bin(*op));
            }
            Expr::Logical(op, a, b) => {
                self.expr(a)?;
                let j = self.jump(log(*op));
                self.expr(b)?;
                self.patch(j);
            }
            Expr::Assign(op, t, v) => self.assign(*op, t, v)?,
            Expr::Cond(c, a, b) => {
                let j = self.cond_jump(c)?;
                self.expr(a)?;
                let e = self.jump(Op::Jmp(0));
                self.patch(j);
                self.expr(b)?;
                self.patch(e);
            }
            Expr::Call(f, a, pos, opt) => {
                self.callee(f)?;
                self.opt(*opt, true);
                let spread = self.args(a)?;
                self.at(*pos);
                self.op(if spread { Op::CallSpread } else { Op::Call(a.len() as u32) });
            }
            Expr::New(f, a, pos) => {
                self.expr(f)?;
                let spread = self.args(a)?;
                self.at(*pos);
                self.op(if spread { Op::NewSpread } else { Op::New(a.len() as u32) });
            }
            Expr::Member(o, k, pos, opt) => {
                self.expr(o)?;
                self.opt(*opt, false);
                self.at(*pos);
                self.op(Op::GetProp(*k));
            }
            Expr::Index(o, k, pos, opt) => {
                self.expr(o)?;
                self.opt(*opt, false);
                if let Expr::Str(s) = &**k {
                    self.at(*pos);
                    self.op(Op::GetProp(Key::from_js(s)));
                    return Ok(());
                }
                self.expr(k)?;
                self.at(*pos);
                self.op(Op::GetIndex);
            }
            Expr::Private(o, n, opt) => {
                self.expr(o)?;
                self.opt(*opt, false);
                self.load(*n);
                self.op(Op::GetPriv);
            }
            Expr::PrivateIn(n, o) => {
                self.expr(o)?;
                self.load(*n);
                self.op(Op::HasPriv);
            }
            Expr::SuperMember(k) => {
                self.super_ref(k)?;
                self.op(Op::GetSuper);
            }
            Expr::SuperCall(a, pos) => {
                self.load(Key::active_fn);
                self.load(Key::new_target);
                let spread = self.args(a)?;
                self.at(*pos);
                self.op(if spread { Op::SuperCallSpread } else { Op::SuperCall(a.len() as u32) });
                self.op(Op::Dup);
                self.store(Key::k_this, true);
            }
            Expr::Chain(e) => {
                let saved = std::mem::take(&mut self.chain);
                self.expr(e)?;
                let j = self.jump(Op::Jmp(0));
                for j in std::mem::replace(&mut self.chain, saved) {
                    self.patch(j);
                }
                self.op(Op::Undef);
                self.patch(j);
            }
            Expr::Seq(v) => {
                let (l, i) = v.split_last().unwrap();
                i.iter().try_for_each(|e| self.effect(e))?;
                self.expr(l)?;
            }
            Expr::Yield(v, star) => {
                match v {
                    Some(v) => self.expr(v)?,
                    None => self.op(Op::Undef),
                }
                let is_async = self.flags.is_async;
                if *star {
                    return self.yield_star(is_async);
                }
                if is_async {
                    self.op(Op::Await);
                }
                self.yield_op();
            }
            Expr::Await(e) => {
                self.expr(e)?;
                self.op(Op::Await);
            }
            Expr::Import(e) => {
                self.expr(e)?;
                self.op(Op::Import);
            }
            Expr::ImportMeta => self.op(Op::ImportMeta),
            Expr::Paren(e) => self.expr(e)?,
        }
        Ok(())
    }

    fn yield_op(&mut self) {
        self.op(Op::Yield);
        let j = self.jump(Op::JmpNotReturn(0));
        if self.flags.is_async {
            self.op(Op::Await);
        }
        // Operands below the received value are dropped by `Return`.
        self.exit(Exit::Return);
        self.patch(j);
    }
    fn yield_star(&mut self, is_async: bool) -> Res {
        let s = self.slot();
        self.slot();
        self.op(if is_async { Op::AsyncIterInit(s) } else { Op::IterInit(s) });
        self.op(Op::Undef);
        let top = self.here();
        self.op(Op::YieldStar(s));
        if is_async {
            self.op(Op::Await);
        }
        let done = self.jump(Op::YieldStarDone(0));
        self.op(Op::Yield);
        self.op(Op::Jmp(top));
        self.patch(done);
        let j = self.jump(Op::JmpNotReturn(0));
        self.exit(Exit::Return);
        self.patch(j);
        Ok(())
    }

    fn delete(&mut self, x: &Expr) -> Res {
        match x {
            Expr::Member(o, k, _, opt) => {
                self.expr(o)?;
                self.opt(*opt, false);
                self.op(Op::DelProp(*k));
            }
            Expr::Index(o, k, _, opt) => {
                self.expr(o)?;
                self.opt(*opt, false);
                self.expr(k)?;
                self.op(Op::DelIndex);
            }
            Expr::Chain(c) => {
                let saved = std::mem::take(&mut self.chain);
                self.delete(c)?;
                let e = self.jump(Op::Jmp(0));
                for j in std::mem::replace(&mut self.chain, saved) {
                    self.patch(j);
                }
                self.op(Op::True);
                self.patch(e);
            }
            Expr::Paren(e) => self.delete(e)?,
            Expr::Ident(n, _) => {
                let known = self.scopes.iter().any(|s| s.vars.contains_key(n));
                if known {
                    self.op(Op::False);
                } else {
                    self.op(Op::GlobalThis);
                    self.op(Op::DelProp(*n));
                }
            }
            e => {
                self.effect(e)?;
                self.op(Op::True);
            }
        }
        Ok(())
    }

    /// Pushes the parts of an assignable reference and, with `read`, its value.
    /// Returns how many operands the reference itself takes.
    fn reference(&mut self, t: &Expr, read: bool, pos: u32) -> Res<u32> {
        Ok(match t {
            Expr::Ident(n, _) => {
                if read {
                    self.at(pos);
                    self.load(*n);
                }
                0
            }
            Expr::Member(o, k, pos, _) => {
                self.expr(o)?;
                if read {
                    self.op(Op::Dup);
                    self.at(*pos);
                    self.op(Op::GetProp(*k));
                }
                1
            }
            Expr::Index(o, k, pos, _) => {
                self.expr(o)?;
                self.expr(k)?;
                if read {
                    self.op(Op::ToKey);
                    self.op(Op::Dup2);
                    self.at(*pos);
                    self.op(Op::GetIndex);
                }
                2
            }
            Expr::Private(o, n, _) => {
                self.expr(o)?;
                self.load(*n);
                if read {
                    self.op(Op::Dup2);
                    self.op(Op::GetPriv);
                }
                2
            }
            Expr::SuperMember(k) => {
                self.super_ref(k)?;
                if read {
                    let t = self.slot();
                    self.op(Op::TeeLoc(t));
                    // this fn key → this fn key value
                    self.load(Key::k_this);
                    self.load(Key::active_fn);
                    self.op(Op::GetLoc(t));
                    self.op(Op::GetSuper);
                }
                3
            }
            Expr::Paren(e) => self.reference(e, read, pos)?,
            _ => return Err("Invalid left-hand side in assignment".into()),
        })
    }
    /// Stores the top of the stack into a reference pushed before, leaving the value.
    fn put(&mut self, t: &Expr, pos: u32) -> Res {
        match t {
            Expr::Ident(n, _) => {
                self.op(Op::Dup);
                self.at(pos);
                self.store(*n, false);
            }
            Expr::Member(_, k, pos, _) => {
                self.at(*pos);
                self.op(Op::SetProp(*k));
            }
            Expr::Index(_, _, pos, _) => {
                self.at(*pos);
                self.op(Op::SetIndex);
            }
            Expr::Private(..) => self.op(Op::SetPriv),
            Expr::SuperMember(_) => self.op(Op::SetSuper),
            Expr::Paren(e) => self.put(e, pos)?,
            _ => return Err("Invalid left-hand side in assignment".into()),
        }
        Ok(())
    }

    fn assign(&mut self, op: AssignOp, t: &Pat, v: &Expr) -> Res {
        let Pat::Expr(target) = t else {
            self.expr(v)?;
            self.op(Op::Dup);
            return self.bind(t, false);
        };
        match op {
            AssignOp::Set => {
                self.reference(target, false, 0)?;
                self.expr(v)?;
                self.put(target, 0)
            }
            AssignOp::Bin(b) => {
                self.reference(target, true, 0)?;
                self.expr(v)?;
                self.op(bin(b));
                self.put(target, 0)
            }
            AssignOp::Log(l) => {
                let n = self.reference(target, true, 0)?;
                let j = self.jump(log(l));
                self.expr(v)?;
                self.put(target, 0)?;
                if n == 0 {
                    self.patch(j);
                    return Ok(());
                }
                let e = self.jump(Op::Jmp(0));
                self.patch(j);
                // Short circuit: drop the reference below the value.
                for _ in 0..n {
                    self.op(Op::Swap);
                    self.op(Op::Pop);
                }
                self.patch(e);
                Ok(())
            }
        }
    }
}

fn log(op: LogOp) -> Op {
    match op {
        LogOp::And => Op::JmpFKeep(0),
        LogOp::Or => Op::JmpTKeep(0),
        LogOp::Nullish => Op::JmpNotNullishKeep(0),
    }
}
fn bin(op: BinOp) -> Op {
    macro_rules! m { ($($n:ident)*) => { match op { $(BinOp::$n => Op::$n),* } }; }
    m!(Add Sub Mul Div Mod Exp BitAnd BitOr BitXor Shl Shr UShr Eq Ne SEq SNe Lt Gt Le Ge In InstanceOf)
}
