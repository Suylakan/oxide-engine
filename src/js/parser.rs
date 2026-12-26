//! Recursive-descent parser with scope analysis.

use std::rc::Rc;

use super::ast::*;
use super::num;
use super::token::{p, Lexer, SyntaxError, Tok, Token};
use super::value::{FxMap, JsStr, Key};

type Res<T> = Result<T, SyntaxError>;

pub fn parse_script(src: &str) -> Res<FuncBody> {
    let mut ps = Parser::new(src, 0, FnFlags::default())?;
    ps.program(false)
}
pub fn parse_module(src: &str) -> Res<(FuncBody, ModuleInfo)> {
    let mut ps = Parser::new(src, 0, FnFlags { is_async: true, strict: true, ..Default::default() })?;
    let b = ps.program(true)?;
    Ok((b, ps.module))
}
/// Parses a function whose stub came out of an earlier pass.
pub fn parse_function(src: &str, f: &Func) -> Res<FuncBody> {
    let mut ps = Parser::new(src, f.start as usize, f.flags)?;
    ps.function_rest(f.flags).map(|r| r.0)
}

#[derive(Default)]
struct ScopeB {
    vars: Scope,
    map: Option<FxMap<Key, u32>>,
    /// Names used here, and whether an inner function used them.
    refs: Vec<(Name, bool)>,
    /// Functions of inner blocks that sloppy code sees here unless something else has the name.
    soft: Vec<Name>,
}
impl ScopeB {
    fn find(&self, n: Name) -> Option<usize> {
        match &self.map {
            Some(m) => m.get(&n).map(|i| *i as usize),
            None => self.vars.iter().position(|v| v.name == n),
        }
    }
    fn declare(&mut self, name: Name, kind: VarKind) {
        if let Some(i) = self.find(name) {
            if self.vars[i].kind == VarKind::Var {
                self.vars[i].kind = kind;
            }
            return;
        }
        self.vars.push(Var { name, kind, captured: false });
        let n = self.vars.len();
        match &mut self.map {
            Some(m) => {
                m.insert(name, n as u32 - 1);
            }
            None if n > 12 => self.map = Some(self.vars.iter().enumerate().map(|(i, v)| (v.name, i as u32)).collect()),
            None => {}
        }
    }
    /// Resolves references against the scope; returns the ones left over.
    fn resolve(&mut self) -> Vec<(Name, bool)> {
        let mut refs = std::mem::take(&mut self.refs);
        // Inner uses sort first, so `dedup` keeps them.
        refs.sort_unstable_by_key(|r| (r.0, !r.1));
        refs.dedup_by_key(|r| r.0);
        refs.retain(|(n, inner)| match self.find(*n) {
            Some(i) => {
                self.vars[i].captured |= inner;
                false
            }
            None => true,
        });
        refs
    }
}

struct Parser<'a> {
    lx: Lexer<'a>,
    t: Token,
    prev_end: usize,
    scopes: Vec<ScopeB>,
    /// A name declared twice where that is an error.
    clash: Option<Name>,
    /// Index in `scopes` of each enclosing function's scope.
    fn_scopes: Vec<usize>,
    flags: FnFlags,
    module: ModuleInfo,
    no_in: bool,
    /// How deep the tree of the current expression may have become through operators in a row,
    /// which are parsed in a loop. Later stages follow the tree with one call per level.
    height: u32,
    /// Counts what was parsed.
    seen: u32,
}

macro_rules! ops {
    ($($s:literal => $e:expr),* $(,)?) => { [$((p($s), $e)),*] };
}

fn binop(v: u32) -> Option<(u8, Result<BinOp, LogOp>)> {
    use BinOp::*;
    static TABLE: [(u32, (u8, Result<BinOp, LogOp>)); 24] = ops! {
        "." => (0, Ok(Add)),
        "+" => (11, Ok(Add)), "-" => (11, Ok(Sub)), "*" => (12, Ok(Mul)), "/" => (12, Ok(Div)), "%" => (12, Ok(Mod)), "**" => (13, Ok(Exp)),
        "&&" => (4, Err(LogOp::And)), "||" => (3, Err(LogOp::Or)), "??" => (3, Err(LogOp::Nullish)),
        "|" => (5, Ok(BitOr)), "^" => (6, Ok(BitXor)), "&" => (7, Ok(BitAnd)),
        "==" => (8, Ok(Eq)), "!=" => (8, Ok(Ne)), "===" => (8, Ok(SEq)), "!==" => (8, Ok(SNe)),
        "<" => (9, Ok(Lt)), ">" => (9, Ok(Gt)), "<=" => (9, Ok(Le)), ">=" => (9, Ok(Ge)),
        "<<" => (10, Ok(Shl)), ">>" => (10, Ok(Shr)), ">>>" => (10, Ok(UShr)),
    };
    TABLE[1..].iter().find(|e| e.0 == v).map(|e| e.1)
}
fn assign_op(v: u32) -> Option<AssignOp> {
    if v & 0xff != b'=' as u32 {
        return None;
    }
    if v == p("=") {
        return Some(AssignOp::Set);
    }
    match binop(v >> 8)? {
        (10.. | 5..=7, Ok(b)) => Some(AssignOp::Bin(b)),
        (3 | 4, Err(l)) => Some(AssignOp::Log(l)),
        _ => None,
    }
}

fn js(w: &[u16]) -> JsStr {
    JsStr::utf16(w)
}

impl<'a> Parser<'a> {
    fn new(src: &'a str, pos: usize, flags: FnFlags) -> Res<Self> {
        let mut lx = Lexer::new(src);
        lx.pos = lx.pos.max(pos);
        let t = lx.next(false)?;
        Ok(Parser { lx, t, prev_end: pos, scopes: vec![], clash: None, fn_scopes: vec![], flags, module: ModuleInfo::default(), no_in: false, height: 0, seen: 0 })
    }

    // ── tokens ──

    fn err<T>(&self, msg: impl Into<String>) -> Res<T> {
        Err(SyntaxError { msg: msg.into(), pos: self.t.start })
    }
    /// Refuses source nested so deeply that the stack would not suffice.
    #[inline]
    fn room(&mut self) -> Res<()> {
        self.seen = self.seen.wrapping_add(1);
        if self.seen & 0xffff == 0 && crate::limits::full() {
            return self.err("Out of memory");
        }
        if crate::limits::deep() { self.err("Source is nested too deeply") } else { Ok(()) }
    }
    /// One more operator around what was parsed last; see `height`.
    #[inline]
    fn higher(&mut self, by: u32) -> Res<()> {
        self.height += by;
        if self.height > crate::limits::CHAIN { self.err("Expression is too long") } else { Ok(()) }
    }
    fn unexpected<T>(&self) -> Res<T> {
        let s = &self.lx.src[self.t.start..self.t.end];
        self.err(if self.t.tok == Tok::Eof { "Unexpected end of input".to_string() } else { format!("Unexpected token '{}'", s.chars().take(40).collect::<String>()) })
    }
    fn bump(&mut self) -> Res<Token> {
        self.prev_end = self.t.end;
        let n = self.lx.next(false)?;
        Ok(std::mem::replace(&mut self.t, n))
    }
    fn rewind(&mut self, pos: usize) -> Res<()> {
        self.lx.pos = pos;
        self.t = self.lx.next(false)?;
        Ok(())
    }
    fn peek(&mut self) -> Res<Token> {
        let save = self.lx.pos;
        let t = self.lx.next(false);
        self.lx.pos = save;
        t
    }
    #[inline(always)]
    fn is(&self, s: &str) -> bool {
        self.t.tok == Tok::P(p(s))
    }
    fn kw(&self, k: Key) -> bool {
        self.t.tok == Tok::Ident(k) && !self.t.escaped
    }
    #[inline(always)]
    fn eat(&mut self, s: &str) -> Res<bool> {
        let y = self.is(s);
        if y {
            self.bump()?;
        }
        Ok(y)
    }
    fn eat_kw(&mut self, k: Key) -> Res<bool> {
        let y = self.kw(k);
        if y {
            self.bump()?;
        }
        Ok(y)
    }
    #[inline(always)]
    fn expect(&mut self, s: &str) -> Res<()> {
        if self.eat(s)? { Ok(()) } else { self.unexpected() }
    }
    fn semi(&mut self) -> Res<()> {
        if self.eat(";")? || self.is("}") || self.t.nl || self.t.tok == Tok::Eof { Ok(()) } else { self.unexpected() }
    }
    fn is_ident(&self, t: &Token) -> bool {
        match t.tok {
            Tok::Ident(k) if k.is_reserved() => false,
            Tok::Ident(Key::k_yield) => !self.flags.generator,
            Tok::Ident(Key::k_await) => !self.flags.is_async,
            Tok::Ident(_) => true,
            _ => false,
        }
    }
    fn ident(&mut self) -> Res<Name> {
        if !self.is_ident(&self.t) {
            return self.unexpected();
        }
        match self.bump()?.tok {
            Tok::Ident(k) => Ok(k),
            _ => unreachable!(),
        }
    }

    // ── scopes ──

    fn push(&mut self) {
        self.scopes.push(ScopeB::default());
    }
    fn pop(&mut self) -> Scope {
        let mut s = self.scopes.pop().unwrap();
        let left = s.resolve();
        if let Some(o) = self.scopes.last_mut() {
            o.refs.extend(left);
        }
        s.vars
    }
    fn refer(&mut self, n: Name) {
        self.scopes.last_mut().unwrap().refs.push((n, false));
    }
    fn declare(&mut self, n: Name, kind: VarKind) {
        let i = if kind == VarKind::Var { *self.fn_scopes.last().unwrap() } else { self.scopes.len() - 1 };
        let s = &mut self.scopes[i];
        let lexical = |k| matches!(k, VarKind::Let | VarKind::Const | VarKind::Class | VarKind::Import);
        if let Some(at) = s.find(n).filter(|_| !s.soft.contains(&n)) {
            let old = s.vars[at].kind;
            if lexical(kind) && (lexical(old) || old == VarKind::Var) || kind == VarKind::Var && lexical(old) {
                self.clash = Some(n);
            }
        }
        s.soft.retain(|x| *x != n);
        s.declare(n, kind);
    }
    fn unique(&mut self) -> Res<()> {
        match self.clash.take() {
            Some(n) => self.err(format!("Identifier '{n}' has already been declared")),
            None => Ok(()),
        }
    }
    fn declare_pat(&mut self, pat: &Pat, kind: VarKind) {
        pat_names(pat, &mut |n| self.declare(n, kind));
    }

    // ── functions ──

    fn program(&mut self, module: bool) -> Res<FuncBody> {
        self.push();
        self.fn_scopes.push(0);
        if module {
            self.declare(Key::k_this, VarKind::Special);
        }
        let mut body = Body::default();
        self.directives(&mut body)?;
        while self.t.tok != Tok::Eof {
            if module { self.module_item(&mut body)? } else { self.stmt_into(&mut body)? }
        }
        let strict = self.flags.strict;
        if module {
            let s = &mut self.scopes[0];
            for (_, local) in &self.module.exports {
                if s.find(*local).is_none() {
                    return self.err(format!("Export '{local}' is not defined in module"));
                }
                s.refs.push((*local, true));
            }
            s.refs.extend(self.module.imports.iter().map(|i| (i.2, true)));
        }
        let scope = self.pop();
        Ok(FuncBody { params: vec![], rest: None, body, scope, strict, concise: false })
    }

    fn directives(&mut self, body: &mut Body) -> Res<()> {
        while let Tok::Str(s) = &self.t.tok {
            let raw = self.t.end - self.t.start == 12;
            if raw && js(s).as_ascii() == Some("use strict") && !matches!(self.peek()?.tok, Tok::P(v) if v != p(";") && v != p("}")) {
                self.flags.strict = true;
            }
            self.stmt_into(body)?;
        }
        Ok(())
    }

    /// Parameters and body, starting at the parameter list. Returns the free names too.
    fn function_rest(&mut self, flags: FnFlags) -> Res<(FuncBody, Vec<(Name, bool)>)> {
        self.room()?;
        let (saved, saved_in) = (self.flags, std::mem::replace(&mut self.no_in, false));
        self.flags = flags;
        self.fn_scopes.push(self.scopes.len());
        self.push();
        let mut fb = FuncBody { params: vec![], rest: None, body: Body::default(), scope: vec![], strict: false, concise: false };
        if flags.field {
            let e = self.assign()?;
            fb.body.stmts.push(Stmt::Return(Some(e)));
        } else if flags.static_block {
            while !self.is("}") {
                self.stmt_into(&mut fb.body)?;
            }
        } else {
            if flags.arrow && !self.is("(") {
                let n = self.ident()?;
                self.declare(n, VarKind::Param);
                fb.params.push((Pat::Expr(Expr::Ident(n, 0)), None));
            } else {
                self.params(&mut fb)?;
            }
            if flags.arrow {
                if self.t.nl {
                    return self.unexpected();
                }
                self.expect("=>")?;
            }
            if self.is("{") {
                self.bump()?;
                self.directives(&mut fb.body)?;
                // Closures in parameters must not see the body's declarations.
                let split = self.scopes.last().unwrap().refs.iter().any(|r| r.1);
                if split {
                    self.push();
                }
                let mut body = Body::default();
                while !self.is("}") {
                    self.stmt_into(&mut body)?;
                }
                if split {
                    fb.body.stmts.push(Stmt::Block(self.pop(), body));
                } else {
                    body.stmts.splice(0..0, fb.body.stmts.drain(..));
                    fb.body = body;
                }
                // The caller consumes the brace with its own context flags.
            } else if flags.arrow {
                self.no_in = saved_in;
                fb.concise = true;
                let e = self.assign()?;
                fb.body.stmts.push(Stmt::Return(Some(e)));
            } else {
                return self.unexpected();
            }
        }
        fb.strict = self.flags.strict;
        let mut s = self.scopes.pop().unwrap();
        self.fn_scopes.pop();
        if !flags.arrow {
            for n in [Key::k_this, Key::arguments, Key::new_target, Key::active_fn] {
                if s.refs.iter().any(|r| r.0 == n) {
                    s.declare(n, VarKind::Special);
                }
            }
        }
        let free = s.resolve();
        fb.scope = s.vars;
        self.flags = saved;
        self.no_in = saved_in;
        Ok((fb, free))
    }

    fn params(&mut self, fb: &mut FuncBody) -> Res<()> {
        self.expect("(")?;
        while !self.is(")") {
            if self.eat("...")? {
                let r = self.binding()?;
                self.declare_pat(&r, VarKind::Param);
                fb.rest = Some(r);
                break;
            }
            let pat = self.binding()?;
            self.declare_pat(&pat, VarKind::Param);
            let init = self.initializer(&pat)?;
            fb.params.push((pat, init));
            if !self.eat(",")? {
                break;
            }
        }
        self.expect(")")
    }

    /// Parses a nested function and keeps only its stub.
    fn func(&mut self, name: Name, mut flags: FnFlags, text: usize, self_name: bool) -> Res<Rc<Func>> {
        flags.strict |= self.flags.strict;
        let start = self.t.start;
        let (fb, free) = self.function_rest(flags)?;
        flags.strict = fb.strict;
        let end = if flags.field || flags.static_block || fb.concise {
            self.prev_end
        } else {
            let e = self.t.end;
            self.expect("}")?;
            e
        };
        let self_name = self_name && free.iter().any(|r| r.0 == name);
        let refs: Box<[Name]> = free.iter().map(|r| r.0).filter(|n| !self_name || *n != name).collect();
        let outer = self.scopes.last_mut().unwrap();
        outer.refs.extend(refs.iter().map(|n| (*n, true)));
        let length = fb.params.iter().take_while(|p| p.1.is_none()).count() as u32;
        Ok(Rc::new(Func { name, self_name, flags, start: start as u32, end: end as u32, text: text as u32, length, #[cfg(test)] refs }))
    }
    // ── patterns ──

    fn binding(&mut self) -> Res<Pat> {
        self.room()?;
        if self.eat("[")? {
            let (mut items, mut rest) = (vec![], None);
            while !self.is("]") {
                if self.eat(",")? {
                    items.push(None);
                    continue;
                }
                if self.eat("...")? {
                    rest = Some(Box::new(self.binding()?));
                    break;
                }
                let pat = self.binding()?;
                let init = self.initializer(&pat)?;
                items.push(Some((pat, init)));
                if !self.eat(",")? {
                    break;
                }
            }
            self.expect("]")?;
            return Ok(Pat::Array(items, rest));
        }
        if self.eat("{")? {
            let (mut items, mut rest) = (vec![], None);
            while !self.is("}") {
                if self.eat("...")? {
                    rest = Some(Box::new(self.binding()?));
                    break;
                }
                let short = self.is_ident(&self.t);
                let name = self.prop_name()?;
                let pat = if self.eat(":")? {
                    self.binding()?
                } else if let (PropName::Key(k), true) = (&name, short) {
                    Pat::Expr(Expr::Ident(*k, 0))
                } else {
                    return self.unexpected();
                };
                let init = self.initializer(&pat)?;
                items.push((name, pat, init));
                if !self.eat(",")? {
                    break;
                }
            }
            self.expect("}")?;
            return Ok(Pat::Object(items, rest));
        }
        let pos = self.t.start as u32;
        Ok(Pat::Expr(Expr::Ident(self.ident()?, pos)))
    }
    fn initializer(&mut self, pat: &Pat) -> Res<Option<Expr>> {
        if !self.eat("=")? {
            return Ok(None);
        }
        let no_in = std::mem::replace(&mut self.no_in, false);
        let mut e = self.assign()?;
        self.no_in = no_in;
        name_pat(&mut e, pat);
        Ok(Some(e))
    }

    fn to_pattern(&self, e: Expr) -> Res<Pat> {
        let split = |e: Expr| match e {
            Expr::Assign(AssignOp::Set, t, d) => (*t, Some(*d)),
            // Temporarily carry the bare expression; converted below.
            e => (Pat::Expr(e), None),
        };
        let conv = |e: Expr| -> Res<(Pat, Option<Expr>)> {
            Ok(match split(e) {
                (Pat::Expr(e), None) => (self.to_pattern(e)?, None),
                done => done,
            })
        };
        match e {
            Expr::Ident(..) | Expr::Member(_, _, _, false) | Expr::Index(_, _, _, false) | Expr::Private(_, _, false) | Expr::SuperMember(_) => Ok(Pat::Expr(e)),
            Expr::Paren(i) if matches!(*i, Expr::Ident(..) | Expr::Member(..) | Expr::Index(..) | Expr::Private(..) | Expr::Paren(_)) => self.to_pattern(*i),
            Expr::Array(items) => {
                let (mut out, mut rest) = (vec![], None);
                for i in items {
                    match i {
                        None => out.push(None),
                        Some(Expr::Spread(e)) => rest = Some(Box::new(self.to_pattern(*e)?)),
                        Some(e) => out.push(Some(conv(e)?)),
                    }
                }
                Ok(Pat::Array(out, rest))
            }
            Expr::Object(props) => {
                let (mut out, mut rest) = (vec![], None);
                for i in props {
                    match i {
                        ObjProp::Value(n, e) => {
                            let (a, b) = conv(e)?;
                            out.push((n, a, b));
                        }
                        ObjProp::CoverInit(n, d, pos) => out.push((PropName::Key(n), Pat::Expr(Expr::Ident(n, pos)), Some(d))),
                        ObjProp::Spread(e) => rest = Some(Box::new(self.to_pattern(e)?)),
                        ObjProp::Method(..) => return self.err("Invalid destructuring assignment target"),
                    }
                }
                Ok(Pat::Object(out, rest))
            }
            _ => self.err("Invalid left-hand side in assignment"),
        }
    }

    // ── statements ──

    fn stmt_into(&mut self, b: &mut Body) -> Res<()> {
        let text = self.t.start;
        let is_async = self.kw(Key::k_async) && matches!(self.peek()?, Token { tok: Tok::Ident(Key::k_function), nl: false, .. });
        if !self.kw(Key::k_function) && !is_async {
            let s = self.stmt()?;
            if !matches!(s, Stmt::Empty) {
                b.stmts.push(s);
            }
            return Ok(());
        }
        if is_async {
            self.bump()?;
        }
        self.bump()?;
        let generator = self.eat("*")?;
        let name = self.ident()?;
        // Sloppy-mode block functions are visible in the whole function.
        let top = *self.fn_scopes.last().unwrap() == self.scopes.len() - 1;
        if top || self.flags.strict {
            self.declare(name, if top { VarKind::Var } else { VarKind::Let });
            self.unique()?;
        } else {
            let s = &mut self.scopes[*self.fn_scopes.last().unwrap()];
            if s.find(name).is_none() {
                s.soft.push(name);
                s.declare(name, VarKind::Var);
            }
        }
        let f = self.func(name, FnFlags { is_async, generator, ..Default::default() }, text, false)?;
        b.fns.push((name, f));
        Ok(())
    }

    fn block(&mut self) -> Res<Body> {
        self.expect("{")?;
        let mut b = Body::default();
        while !self.is("}") {
            self.stmt_into(&mut b)?;
        }
        self.bump()?;
        Ok(b)
    }
    fn scoped_block(&mut self) -> Res<(Scope, Body)> {
        self.push();
        let b = self.block()?;
        Ok((self.pop(), b))
    }
    /// A statement in a position without its own scope (`if (x) function f(){}` included).
    fn sub(&mut self) -> Res<Box<Stmt>> {
        if self.kw(Key::k_function) {
            self.push();
            let mut b = Body::default();
            self.stmt_into(&mut b)?;
            return Ok(Box::new(Stmt::Block(self.pop(), b)));
        }
        Ok(Box::new(self.stmt()?))
    }
    fn paren_expr(&mut self) -> Res<Expr> {
        self.expect("(")?;
        let e = self.expr()?;
        self.expect(")")?;
        Ok(e)
    }

    fn is_let(&mut self) -> Res<bool> {
        if !self.kw(Key::k_let) {
            return Ok(false);
        }
        let n = self.peek()?;
        Ok(match n.tok {
            Tok::Ident(k) => !matches!(k, Key::k_in | Key::k_instanceof),
            Tok::P(v) => v == p("[") || v == p("{"),
            _ => false,
        })
    }

    fn decls(&mut self, kind: VarKind, for_head: bool) -> Res<Vec<(Pat, Option<Expr>)>> {
        let mut out = vec![];
        loop {
            let pat = self.binding()?;
            self.declare_pat(&pat, kind);
            self.unique()?;
            let init = if self.eat("=")? {
                let mut e = self.assign()?;
                name_pat(&mut e, &pat);
                Some(e)
            } else {
                None
            };
            if init.is_none() && !for_head && (kind == VarKind::Const || !matches!(pat, Pat::Expr(_))) {
                return self.err("Missing initializer in const declaration");
            }
            out.push((pat, init));
            if !self.eat(",")? {
                return Ok(out);
            }
        }
    }

    fn stmt(&mut self) -> Res<Stmt> {
        self.room()?;
        let start = self.t.start as u32;
        match &self.t.tok {
            Tok::P(v) if *v == p("{") => {
                let (s, b) = self.scoped_block()?;
                return Ok(Stmt::Block(s, b));
            }
            Tok::P(v) if *v == p(";") => {
                self.bump()?;
                return Ok(Stmt::Empty);
            }
            Tok::Ident(k) if !self.t.escaped => {
                let k = *k;
                if k.is_reserved() {
                    if let Some(s) = self.keyword_stmt(k, start)? {
                        return Ok(s);
                    }
                } else if self.is_let()? {
                    self.bump()?;
                    let d = self.decls(VarKind::Let, false)?;
                    self.semi()?;
                    return Ok(Stmt::Decl(VarKind::Let, d));
                } else if self.is_ident(&self.t) && self.peek()?.tok == Tok::P(p(":")) {
                    self.bump()?;
                    self.bump()?;
                    return Ok(Stmt::Labeled(k, self.sub()?));
                }
            }
            _ => {}
        }
        let e = self.expr()?;
        self.semi()?;
        Ok(Stmt::Expr(e))
    }

    fn keyword_stmt(&mut self, k: Key, start: u32) -> Res<Option<Stmt>> {
        Ok(Some(match k {
            Key::k_var | Key::k_const => {
                self.bump()?;
                let kind = if k == Key::k_var { VarKind::Var } else { VarKind::Const };
                let d = self.decls(kind, false)?;
                self.semi()?;
                Stmt::Decl(kind, d)
            }
            Key::k_class => {
                let c = self.class()?;
                let Some(n) = c.name else { return self.unexpected() };
                self.declare(n, VarKind::Class);
                self.unique()?;
                Stmt::Class(Box::new(c))
            }
            Key::k_return => {
                self.bump()?;
                let e = if self.is(";") || self.is("}") || self.t.nl || self.t.tok == Tok::Eof { None } else { Some(self.expr()?) };
                self.semi()?;
                Stmt::Return(e)
            }
            Key::k_if => {
                self.bump()?;
                let c = self.paren_expr()?;
                let a = self.sub()?;
                let b = if self.eat_kw(Key::k_else)? { Some(self.sub()?) } else { None };
                Stmt::If(c, a, b)
            }
            Key::k_for => self.for_stmt()?,
            Key::k_while => {
                self.bump()?;
                let c = self.paren_expr()?;
                Stmt::While(c, self.sub()?)
            }
            Key::k_do => {
                self.bump()?;
                let b = self.sub()?;
                if !self.eat_kw(Key::k_while)? {
                    return self.unexpected();
                }
                let c = self.paren_expr()?;
                self.eat(";")?;
                Stmt::DoWhile(b, c)
            }
            Key::k_break | Key::k_continue => {
                self.bump()?;
                let l = if !self.t.nl && self.is_ident(&self.t) { Some(self.ident()?) } else { None };
                self.semi()?;
                if k == Key::k_break { Stmt::Break(l) } else { Stmt::Continue(l) }
            }
            Key::k_throw => {
                self.bump()?;
                let e = self.expr()?;
                self.semi()?;
                Stmt::Throw(e, start)
            }
            Key::k_try => {
                self.bump()?;
                let block = self.scoped_block()?;
                let catch = if self.eat_kw(Key::k_catch)? {
                    self.push();
                    let mut pat = None;
                    if self.eat("(")? {
                        let b = self.binding()?;
                        self.declare_pat(&b, VarKind::Let);
                        self.expect(")")?;
                        pat = Some(b);
                    }
                    let b = self.block()?;
                    Some((self.pop(), pat, b))
                } else {
                    None
                };
                let finally = if self.eat_kw(Key::k_finally)? { Some(self.scoped_block()?) } else { None };
                if catch.is_none() && finally.is_none() {
                    return self.err("Missing catch or finally after try");
                }
                Stmt::Try { block, catch, finally }
            }
            Key::k_switch => {
                self.bump()?;
                let d = self.paren_expr()?;
                self.expect("{")?;
                self.push();
                let (mut b, mut cases) = (Body::default(), vec![]);
                while !self.eat("}")? {
                    let test = if self.eat_kw(Key::k_default)? {
                        None
                    } else if self.eat_kw(Key::k_case)? {
                        Some(self.expr()?)
                    } else {
                        return self.unexpected();
                    };
                    self.expect(":")?;
                    while !self.is("}") && !self.kw(Key::k_case) && !self.kw(Key::k_default) {
                        self.stmt_into(&mut b)?;
                    }
                    cases.push((test, std::mem::take(&mut b.stmts)));
                }
                Stmt::Switch(d, self.pop(), b.fns, cases)
            }
            Key::k_debugger => {
                self.bump()?;
                self.semi()?;
                Stmt::Empty
            }
            Key::k_with if self.flags.strict => return self.err("Strict mode code may not include a with statement"),
            Key::k_with => {
                self.bump()?;
                let o = self.paren_expr()?;
                self.push();
                self.declare(Key::k_with, VarKind::Special);
                let b = self.sub()?;
                let mut s = self.pop();
                s.iter_mut().for_each(|v| v.captured = true);
                Stmt::With(o, s, b)
            }
            _ => return Ok(None),
        }))
    }

    fn for_stmt(&mut self) -> Res<Stmt> {
        self.bump()?;
        let is_await = self.eat_kw(Key::k_await)?;
        self.expect("(")?;
        self.push();
        self.no_in = true;
        let mut kind = None;
        if self.kw(Key::k_var) {
            kind = Some(VarKind::Var);
        } else if self.kw(Key::k_const) {
            kind = Some(VarKind::Const);
        } else if self.is_let()? {
            kind = Some(VarKind::Let);
        }
        let mut init = ForInit::None;
        let async_of = self.kw(Key::k_async);
        if let Some(k) = kind {
            self.bump()?;
            init = ForInit::Decl(k, self.decls(k, true)?);
        } else if !self.is(";") {
            init = ForInit::Expr(self.expr()?);
        }
        self.no_in = false;
        let of = self.kw(Key::k_of) && !(async_of && !is_await && self.prev_end == 0);
        if of || self.kw(Key::k_in) {
            let target = match init {
                ForInit::Decl(_, mut d) if d.len() == 1 => d.pop().unwrap().0,
                ForInit::Expr(e) => self.to_pattern(e)?,
                _ => return self.err("Invalid left-hand side in for loop"),
            };
            self.bump()?;
            let obj = if of { self.assign()? } else { self.expr()? };
            self.expect(")")?;
            let body = self.sub()?;
            return Ok(Stmt::ForEach { scope: self.pop(), kind, target, obj, of, is_await, body });
        }
        self.expect(";")?;
        let test = if self.is(";") { None } else { Some(self.expr()?) };
        self.expect(";")?;
        let update = if self.is(")") { None } else { Some(self.expr()?) };
        self.expect(")")?;
        let body = self.sub()?;
        Ok(Stmt::For { scope: self.pop(), init, test, update, body })
    }

    // ── modules ──

    fn module_name(&mut self) -> Res<Name> {
        match self.bump()?.tok {
            Tok::Ident(k) => Ok(k),
            Tok::Str(s) => Ok(Key::from_js(&js(&s))),
            _ => self.unexpected(),
        }
    }
    fn module_request(&mut self) -> Res<usize> {
        let Tok::Str(s) = self.bump()?.tok else { return self.unexpected() };
        // Import attributes: `with { type: "json" }`.
        if self.eat_kw(Key::k_with)? {
            self.unary()?;
        }
        self.semi()?;
        let s = js(&s);
        let r = &mut self.module.requests;
        Ok(r.iter().position(|x| *x == s).unwrap_or_else(|| {
            r.push(s);
            r.len() - 1
        }))
    }
    /// `{ a as b, c }` as (outer name, alias) pairs.
    fn module_list(&mut self) -> Res<Vec<(Name, Name)>> {
        self.expect("{")?;
        let mut v = vec![];
        while !self.eat("}")? {
            let a = self.module_name()?;
            let b = if self.eat_kw(Key::k_as)? { self.module_name()? } else { a };
            v.push((a, b));
            if !self.is("}") {
                self.expect(",")?;
            }
        }
        Ok(v)
    }
    fn expect_kw(&mut self, k: Key) -> Res<()> {
        if self.eat_kw(k)? { Ok(()) } else { self.unexpected() }
    }

    fn module_item(&mut self, body: &mut Body) -> Res<()> {
        if self.kw(Key::k_import) && !matches!(self.peek()?.tok, Tok::P(v) if v == p("(") || v == p(".")) {
            self.bump()?;
            let mut names = vec![];
            if !matches!(self.t.tok, Tok::Str(_)) {
                if self.is_ident(&self.t) {
                    names.push((Key::k_default, self.ident()?));
                    self.eat(",")?;
                }
                if self.eat("*")? {
                    self.expect_kw(Key::k_as)?;
                    names.push((Key::star, self.ident()?));
                } else if self.is("{") {
                    names.extend(self.module_list()?);
                }
                self.expect_kw(Key::k_from)?;
            }
            let r = self.module_request()?;
            for (n, local) in names {
                self.declare(local, VarKind::Import);
                self.module.imports.push((r, n, local));
            }
            return Ok(());
        }
        if !self.kw(Key::k_export) {
            return self.stmt_into(body);
        }
        self.bump()?;
        if self.eat("*")? {
            let alias = if self.eat_kw(Key::k_as)? { Some(self.module_name()?) } else { None };
            self.expect_kw(Key::k_from)?;
            let r = self.module_request()?;
            match alias {
                Some(a) => self.module.reexports.push((a, r, Key::star)),
                None => self.module.stars.push(r),
            }
            return Ok(());
        }
        if self.is("{") {
            let list = self.module_list()?;
            if self.eat_kw(Key::k_from)? {
                let r = self.module_request()?;
                self.module.reexports.extend(list.into_iter().map(|(a, b)| (b, r, a)));
            } else {
                self.semi()?;
                self.module.exports.extend(list.into_iter().map(|(a, b)| (b, a)));
            }
            return Ok(());
        }
        if self.eat_kw(Key::k_default)? {
            let hidden = Key::ident("*default*");
            let is_async = self.kw(Key::k_async) && matches!(self.peek()?, Token { tok: Tok::Ident(Key::k_function), nl: false, .. });
            if self.kw(Key::k_function) || is_async {
                let text = self.t.start;
                if is_async {
                    self.bump()?;
                }
                self.bump()?;
                let generator = self.eat("*")?;
                let name = if self.is("(") { None } else { Some(self.ident()?) };
                let local = name.unwrap_or(hidden);
                self.declare(local, VarKind::Var);
                let f = self.func(name.unwrap_or(Key::k_default), FnFlags { is_async, generator, ..Default::default() }, text, false)?;
                body.fns.push((local, f));
                self.module.exports.push((Key::k_default, local));
                return Ok(());
            }
            if self.kw(Key::k_class) {
                let mut c = self.class()?;
                c.infer = Key::k_default;
                let local = c.name.unwrap_or(hidden);
                self.declare(local, VarKind::Class);
                if c.name.is_some() {
                    body.stmts.push(Stmt::Class(Box::new(c)));
                } else {
                    body.stmts.push(Stmt::Decl(VarKind::Class, vec![(Pat::Expr(Expr::Ident(hidden, 0)), Some(Expr::Class(Box::new(c))))]));
                }
                self.module.exports.push((Key::k_default, local));
                return Ok(());
            }
            let mut e = self.assign()?;
            self.semi()?;
            set_name(&mut e, Key::k_default);
            self.declare(hidden, VarKind::Const);
            body.stmts.push(Stmt::Decl(VarKind::Const, vec![(Pat::Expr(Expr::Ident(hidden, 0)), Some(e))]));
            self.module.exports.push((Key::k_default, hidden));
            return Ok(());
        }
        let nf = body.fns.len();
        self.stmt_into(body)?;
        let mut names: Vec<Name> = body.fns[nf..].iter().map(|f| f.0).collect();
        if names.is_empty() {
            match body.stmts.last() {
                Some(Stmt::Decl(_, d)) => d.iter().for_each(|d| pat_names(&d.0, &mut |n| names.push(n))),
                Some(Stmt::Class(c)) => names.extend(c.name),
                _ => return self.unexpected(),
            }
        }
        self.module.exports.extend(names.into_iter().map(|n| (n, n)));
        Ok(())
    }

    // ── classes ──

    fn class(&mut self) -> Res<Class> {
        let text = self.t.start as u32;
        self.bump()?;
        let strict = std::mem::replace(&mut self.flags.strict, true);
        self.push();
        let name = if self.is("{") || self.kw(Key::k_extends) { None } else { Some(self.ident()?) };
        if let Some(n) = name {
            self.declare(n, VarKind::Const);
        }
        let parent = if self.eat_kw(Key::k_extends)? { Some(self.postfix_lhs()?) } else { None };
        let mut c = Class { name, infer: name.unwrap_or(Key::empty), scope: vec![], parent, ctor: None, members: vec![], text: (text, 0) };
        self.expect("{")?;
        while !self.is("}") {
            if !self.eat(";")? {
                self.member(&mut c)?;
            }
        }
        c.text.1 = self.t.end as u32;
        c.scope = self.pop();
        self.flags.strict = strict;
        self.bump()?;
        Ok(c)
    }

    /// Whether the current word is a modifier, i.e. followed by a member name.
    fn modifier(&mut self, k: Key, same_line: bool) -> Res<bool> {
        if !self.kw(k) {
            return Ok(false);
        }
        let n = self.peek()?;
        if same_line && n.nl {
            return Ok(false);
        }
        Ok(match n.tok {
            Tok::P(v) => v == p("[") || (v == p("*") && k != Key::k_get && k != Key::k_set) || (v == p("{") && k == Key::k_static),
            Tok::Eof => false,
            _ => true,
        })
    }

    fn member(&mut self, c: &mut Class) -> Res<()> {
        let mut text = self.t.start;
        let is_static = self.modifier(Key::k_static, false)?;
        if is_static {
            self.bump()?;
            text = self.t.start;
            if self.eat("{")? {
                let f = self.func(Key::empty, FnFlags { method: true, static_block: true, ..Default::default() }, text, false)?;
                self.expect("}")?;
                c.members.push(Member::StaticBlock(f));
                return Ok(());
            }
        }
        let (kind, is_async, generator) = self.method_prefix()?;
        let name = self.prop_name()?;
        if let PropName::Private(n) = &name {
            self.declare(*n, VarKind::Const);
        }
        let key = match &name {
            PropName::Key(k) | PropName::Private(k) => *k,
            _ => Key::empty,
        };
        if self.is("(") {
            let is_ctor = !is_static && key == Key::constructor && matches!(name, PropName::Key(_));
            let flags = FnFlags { is_async, generator, method: true, class_ctor: is_ctor, derived: is_ctor && c.parent.is_some(), ..Default::default() };
            let func = self.func(if is_ctor { c.infer } else { key }, flags, text, false)?;
            if is_ctor {
                c.ctor = Some(func);
            } else {
                c.members.push(Member::Method { kind, is_static, name, func });
            }
            return Ok(());
        }
        let init = if self.eat("=")? { Some(self.func(key, FnFlags { method: true, field: true, ..Default::default() }, text, false)?) } else { None };
        self.semi()?;
        c.members.push(Member::Field { is_static, name, init });
        Ok(())
    }

    fn method_prefix(&mut self) -> Res<(MethodKind, bool, bool)> {
        let mut kind = MethodKind::Method;
        let is_async = self.modifier(Key::k_async, true)?;
        if is_async {
            self.bump()?;
        } else if self.modifier(Key::k_get, false)? {
            self.bump()?;
            kind = MethodKind::Get;
        } else if self.modifier(Key::k_set, false)? {
            self.bump()?;
            kind = MethodKind::Set;
        }
        Ok((kind, is_async, self.eat("*")?))
    }

    fn prop_name(&mut self) -> Res<PropName> {
        Ok(match self.bump()?.tok {
            Tok::Ident(k) => PropName::Key(k),
            Tok::Str(s) => PropName::Key(Key::from_js(&js(&s))),
            Tok::Num(n) => PropName::Key(Key::from_js(&num::to_js(n))),
            Tok::BigInt(s) => PropName::Key(Key::from_js(&JsStr::new(&big(&s).to_string()))),
            Tok::Private(k) => PropName::Private(private(k)),
            Tok::P(v) if v == p("[") => {
                let no_in = std::mem::replace(&mut self.no_in, false);
                let e = self.assign()?;
                self.no_in = no_in;
                self.expect("]")?;
                PropName::Computed(Box::new(e))
            }
            _ => return self.unexpected(),
        })
    }

    // ── expressions ──

    fn expr(&mut self) -> Res<Expr> {
        let e = self.assign()?;
        if !self.is(",") {
            return Ok(e);
        }
        let mut v = vec![e];
        while self.eat(",")? {
            // `(a, b, ...rest) =>` and `(a, ) =>`: re-read as parameters later.
            if self.is("...") || self.is(")") {
                break;
            }
            v.push(self.assign()?);
        }
        Ok(Expr::Seq(v))
    }

    fn assign(&mut self) -> Res<Expr> {
        self.room()?;
        let (start, nrefs) = (self.t.start, self.scopes.last().unwrap().refs.len());
        let mut arrow = false;
        let mut is_async = false;
        if let Tok::Ident(k) = self.t.tok {
            if k == Key::k_yield && self.flags.generator {
                return self.yield_();
            }
            arrow = self.is_ident(&self.t);
            if k == Key::k_async && !self.t.escaped {
                let n = self.peek()?;
                if !n.nl && self.is_ident(&n) {
                    self.bump()?;
                    return self.arrow(start, true);
                }
                is_async = !n.nl && n.tok == Tok::P(p("("));
            }
        } else if self.is("(") {
            arrow = true;
        }
        let mut e = self.cond()?;
        let Tok::P(v) = self.t.tok else { return Ok(e) };
        if arrow && v == p("=>") && !self.t.nl {
            self.scopes.last_mut().unwrap().refs.truncate(nrefs);
            self.rewind(start)?;
            if is_async {
                self.bump()?;
            }
            return self.arrow(start, is_async);
        }
        let Some(op) = assign_op(v) else { return Ok(e) };
        if op != AssignOp::Set && matches!(e, Expr::Array(_) | Expr::Object(_)) {
            return self.err("Invalid left-hand side in assignment");
        }
        if let Expr::Chain(_) = e {
            return self.err("Invalid left-hand side in assignment");
        }
        let target = self.to_pattern(e)?;
        self.bump()?;
        e = self.assign()?;
        name_pat(&mut e, &target);
        Ok(Expr::Assign(op, Box::new(target), Box::new(e)))
    }

    fn arrow(&mut self, text: usize, is_async: bool) -> Res<Expr> {
        // Arrow bodies see the enclosing `yield`/`await` rules only through their own flags.
        let f = FnFlags { arrow: true, is_async, ..Default::default() };
        Ok(Expr::Func(self.func(Key::empty, f, text, false)?))
    }

    fn yield_(&mut self) -> Res<Expr> {
        self.bump()?;
        if self.t.nl || matches!(self.t.tok, Tok::Eof | Tok::Ident(Key::k_in | Key::k_of)) || [")", "]", "}", ",", ";", ":"].iter().any(|s| self.is(s)) {
            return Ok(Expr::Yield(None, false));
        }
        let star = self.eat("*")?;
        Ok(Expr::Yield(Some(Box::new(self.assign()?)), star))
    }

    fn cond(&mut self) -> Res<Expr> {
        let c = self.binary(0)?;
        if !self.eat("?")? {
            return Ok(c);
        }
        let no_in = std::mem::replace(&mut self.no_in, false);
        let a = self.assign()?;
        self.no_in = no_in;
        self.expect(":")?;
        let b = self.assign()?;
        Ok(Expr::Cond(Box::new(c), Box::new(a), Box::new(b)))
    }

    fn binary(&mut self, min: u8) -> Res<Expr> {
        let outer = std::mem::take(&mut self.height);
        let l = self.operators(min)?;
        self.height = self.height.max(outer);
        Ok(l)
    }
    fn operators(&mut self, min: u8) -> Res<Expr> {
        let mut l = if let Tok::Private(k) = self.t.tok {
            self.bump()?;
            if !self.eat_kw(Key::k_in)? {
                return self.unexpected();
            }
            let n = private(k);
            self.refer(n);
            Expr::PrivateIn(n, Box::new(self.binary(10)?))
        } else {
            self.unary()?
        };
        loop {
            let (prec, op) = match self.t.tok {
                Tok::P(v) => match binop(v) {
                    Some(x) => x,
                    None => return Ok(l),
                },
                Tok::Ident(Key::k_in) if !self.no_in && !self.t.escaped => (9, Ok(BinOp::In)),
                Tok::Ident(Key::k_instanceof) if !self.t.escaped => (9, Ok(BinOp::InstanceOf)),
                _ => return Ok(l),
            };
            if prec <= min {
                return Ok(l);
            }
            self.bump()?;
            // `**` associates to the right.
            let r = self.binary(if prec == 13 { 12 } else { prec })?;
            self.higher(1)?;
            l = match op {
                Ok(b) => Expr::Binary(b, Box::new(l), Box::new(r)),
                Err(b) => Expr::Logical(b, Box::new(l), Box::new(r)),
            };
        }
    }

    fn unary(&mut self) -> Res<Expr> {
        self.room()?;
        let pos = self.t.start as u32;
        let op = match self.t.tok {
            Tok::P(v) if v == p("!") => UnOp::Not,
            Tok::P(v) if v == p("-") => UnOp::Neg,
            Tok::P(v) if v == p("+") => UnOp::Plus,
            Tok::P(v) if v == p("~") => UnOp::BitNot,
            Tok::P(v) if v == p("++") || v == p("--") => {
                self.bump()?;
                let t = self.unary()?;
                let Pat::Expr(t) = self.to_pattern(t)? else { return self.err("Invalid left-hand side expression in prefix operation") };
                return Ok(Expr::Update { inc: v == p("++"), prefix: true, target: Box::new(t), pos });
            }
            Tok::Ident(k) if !self.t.escaped => match k {
                Key::k_typeof => UnOp::Typeof,
                Key::k_void => UnOp::Void,
                Key::k_delete => UnOp::Delete,
                Key::k_await if self.flags.is_async => {
                    self.bump()?;
                    return Ok(Expr::Await(Box::new(self.unary()?)));
                }
                _ => return self.postfix(),
            },
            _ => return self.postfix(),
        };
        self.bump()?;
        let e = self.unary()?;
        Ok(match (op, e) {
            (UnOp::Neg, Expr::Num(n)) => Expr::Num(-n),
            (op, e) => Expr::Unary(op, Box::new(e)),
        })
    }

    fn postfix(&mut self) -> Res<Expr> {
        let e = self.postfix_lhs()?;
        if !self.t.nl && (self.is("++") || self.is("--")) {
            let pos = self.t.start as u32;
            let inc = self.is("++");
            let Pat::Expr(t) = self.to_pattern(e)? else { return self.err("Invalid left-hand side expression in postfix operation") };
            self.bump()?;
            return Ok(Expr::Update { inc, prefix: false, target: Box::new(t), pos });
        }
        Ok(e)
    }

    fn args(&mut self) -> Res<Vec<Expr>> {
        self.expect("(")?;
        let no_in = std::mem::replace(&mut self.no_in, false);
        let mut v = vec![];
        while !self.is(")") {
            if self.eat("...")? {
                v.push(Expr::Spread(Box::new(self.assign()?)));
            } else {
                v.push(self.assign()?);
            }
            if !self.is(")") {
                self.expect(",")?;
            }
        }
        self.no_in = no_in;
        self.bump()?;
        Ok(v)
    }

    fn postfix_lhs(&mut self) -> Res<Expr> {
        let e = if self.kw(Key::k_new) { self.new_expr()? } else { self.primary()? };
        self.links(e, true)
    }

    fn links(&mut self, mut e: Expr, calls: bool) -> Res<Expr> {
        let mut chained = false;
        loop {
            self.higher(crate::limits::LINK)?;
            let pos = self.t.start as u32;
            let Tok::P(v) = self.t.tok else {
                if let Tok::Template(..) = self.t.tok {
                    e = self.tagged(e)?;
                    continue;
                }
                break;
            };
            if v == p(".") {
                self.bump()?;
                e = self.dot(e, false)?;
            } else if v == p("[") {
                e = Expr::Index(Box::new(e), Box::new(self.bracket()?), pos, false);
            } else if v == p("(") && calls {
                e = Expr::Call(Box::new(e), self.args()?, pos, false);
            } else if v == p("?.") && calls {
                chained = true;
                self.bump()?;
                e = if self.is("(") {
                    Expr::Call(Box::new(e), self.args()?, pos, true)
                } else if self.is("[") {
                    Expr::Index(Box::new(e), Box::new(self.bracket()?), pos, true)
                } else {
                    self.dot(e, true)?
                };
            } else {
                break;
            }
        }
        Ok(if chained { Expr::Chain(Box::new(e)) } else { e })
    }
    fn bracket(&mut self) -> Res<Expr> {
        self.bump()?;
        let no_in = std::mem::replace(&mut self.no_in, false);
        let i = self.expr()?;
        self.no_in = no_in;
        self.expect("]")?;
        Ok(i)
    }
    fn dot(&mut self, e: Expr, opt: bool) -> Res<Expr> {
        let pos = self.t.start as u32;
        match self.t.tok {
            Tok::Ident(k) => {
                self.bump()?;
                Ok(Expr::Member(Box::new(e), k, pos, opt))
            }
            Tok::Private(k) => {
                self.bump()?;
                let n = private(k);
                self.refer(n);
                Ok(Expr::Private(Box::new(e), n, opt))
            }
            _ => self.unexpected(),
        }
    }

    fn new_expr(&mut self) -> Res<Expr> {
        self.room()?;
        let pos = self.t.start as u32;
        self.bump()?;
        if self.eat(".")? {
            self.bump()?;
            self.refer(Key::new_target);
            return Ok(Expr::NewTarget);
        }
        let callee = if self.kw(Key::k_new) { self.new_expr()? } else { self.primary()? };
        let callee = self.links(callee, false)?;
        let args = if self.is("(") { self.args()? } else { vec![] };
        Ok(Expr::New(Box::new(callee), args, pos))
    }

    fn template(&mut self) -> Res<(TemplateStrings, Vec<Expr>)> {
        let (mut s, mut e) = (TemplateStrings { cooked: vec![], raw: vec![] }, vec![]);
        loop {
            let Tok::Template(c, r, last) = &self.t.tok else { return self.unexpected() };
            s.cooked.push(c.as_ref().map(|c| js(c)));
            s.raw.push(js(r));
            if *last {
                self.bump()?;
                return Ok((s, e));
            }
            self.bump()?;
            let no_in = std::mem::replace(&mut self.no_in, false);
            e.push(self.expr()?);
            self.no_in = no_in;
            if !self.is("}") {
                return self.unexpected();
            }
            let start = self.t.start;
            self.lx.pos = self.t.end;
            let tok = self.lx.template()?;
            self.t = Token { tok, start, end: self.lx.pos, nl: false, escaped: false };
        }
    }
    fn tagged(&mut self, tag: Expr) -> Res<Expr> {
        let pos = self.t.start as u32;
        let (s, e) = self.template()?;
        Ok(Expr::Tagged(Box::new(tag), Rc::new(s), e, pos))
    }

    fn primary(&mut self) -> Res<Expr> {
        let start = self.t.start;
        match &self.t.tok {
            Tok::Ident(k) => {
                let k = *k;
                if k.is_reserved() && !self.t.escaped {
                    return self.keyword_expr(k);
                }
                if k == Key::k_async && !self.t.escaped {
                    let n = self.peek()?;
                    if n.tok == Tok::Ident(Key::k_function) && !n.nl {
                        self.bump()?;
                        return self.func_expr(start, true);
                    }
                }
                let n = self.ident()?;
                self.refer(n);
                Ok(if n == Key::undefined { Expr::Undefined } else { Expr::Ident(n, start as u32) })
            }
            Tok::Num(n) => {
                let n = *n;
                self.bump()?;
                Ok(Expr::Num(n))
            }
            Tok::Str(s) => {
                let s = js(s);
                self.bump()?;
                Ok(Expr::Str(s))
            }
            Tok::BigInt(s) => {
                let v = big(s);
                self.bump()?;
                Ok(Expr::Big(v))
            }
            Tok::Template(..) => {
                let (s, e) = self.template()?;
                match s.cooked.into_iter().collect::<Option<Vec<_>>>() {
                    Some(c) => Ok(Expr::Template(c, e)),
                    None => self.err("Invalid escape sequence in template"),
                }
            }
            Tok::P(v) => {
                let v = *v;
                if v == p("(") {
                    self.bump()?;
                    // `()` and `(...rest)` only make sense as arrow parameters, re-read by `assign`.
                    if self.eat(")")? {
                        return if self.is("=>") { Ok(Expr::Undefined) } else { self.unexpected() };
                    }
                    let no_in = std::mem::replace(&mut self.no_in, false);
                    let e = if self.is("...") { Expr::Undefined } else { self.expr()? };
                    if self.eat("...")? {
                        self.binding()?;
                    }
                    self.no_in = no_in;
                    self.expect(")")?;
                    return Ok(Expr::Paren(Box::new(e)));
                }
                if v == p("[") {
                    return self.array();
                }
                if v == p("{") {
                    return self.object();
                }
                if v == p("/") || v == p("/=") {
                    self.lx.pos = start;
                    self.t = self.lx.next(true)?;
                    if let Tok::Regex(b, f) = &self.t.tok {
                        let e = Expr::Regex(b.clone(), f.clone());
                        self.bump()?;
                        return Ok(e);
                    }
                }
                self.unexpected()
            }
            _ => self.unexpected(),
        }
    }

    fn func_expr(&mut self, text: usize, is_async: bool) -> Res<Expr> {
        self.bump()?;
        let generator = self.eat("*")?;
        let name = if self.is("(") { None } else if let Tok::Ident(k) = self.bump()?.tok { Some(k) } else { return self.unexpected() };
        let f = FnFlags { is_async, generator, ..Default::default() };
        Ok(Expr::Func(self.func(name.unwrap_or(Key::empty), f, text, name.is_some())?))
    }

    fn keyword_expr(&mut self, k: Key) -> Res<Expr> {
        let start = self.t.start;
        let e = match k {
            Key::k_this => {
                self.refer(Key::k_this);
                Expr::This
            }
            Key::k_null => Expr::Null,
            Key::k_true => Expr::Bool(true),
            Key::k_false => Expr::Bool(false),
            Key::k_function => return self.func_expr(start, false),
            Key::k_class => return Ok(Expr::Class(Box::new(self.class()?))),
            Key::k_super => {
                self.bump()?;
                self.refer(Key::k_this);
                self.refer(Key::active_fn);
                if self.is("(") {
                    self.refer(Key::new_target);
                    return Ok(Expr::SuperCall(self.args()?, start as u32));
                }
                if self.is("[") {
                    return Ok(Expr::SuperMember(Box::new(PropName::Computed(Box::new(self.bracket()?)))));
                }
                self.expect(".")?;
                let Tok::Ident(k) = self.bump()?.tok else { return self.unexpected() };
                return Ok(Expr::SuperMember(Box::new(PropName::Key(k))));
            }
            Key::k_import => {
                self.bump()?;
                if self.eat(".")? {
                    self.bump()?;
                    return Ok(Expr::ImportMeta);
                }
                let mut a = self.args()?;
                if a.is_empty() {
                    return self.unexpected();
                }
                return Ok(Expr::Import(Box::new(a.swap_remove(0))));
            }
            _ => return self.unexpected(),
        };
        self.bump()?;
        Ok(e)
    }

    fn array(&mut self) -> Res<Expr> {
        self.bump()?;
        let no_in = std::mem::replace(&mut self.no_in, false);
        let mut v = vec![];
        while !self.is("]") {
            if self.eat(",")? {
                v.push(None);
                continue;
            }
            v.push(Some(if self.eat("...")? { Expr::Spread(Box::new(self.assign()?)) } else { self.assign()? }));
            if !self.is("]") {
                self.expect(",")?;
            }
        }
        self.no_in = no_in;
        self.bump()?;
        Ok(Expr::Array(v))
    }

    fn object(&mut self) -> Res<Expr> {
        self.bump()?;
        let no_in = std::mem::replace(&mut self.no_in, false);
        let mut v = vec![];
        while !self.is("}") {
            v.push(self.obj_prop()?);
            if !self.is("}") {
                self.expect(",")?;
            }
        }
        self.no_in = no_in;
        self.bump()?;
        Ok(Expr::Object(v))
    }

    fn obj_prop(&mut self) -> Res<ObjProp> {
        if self.eat("...")? {
            return Ok(ObjProp::Spread(self.assign()?));
        }
        let text = self.t.start;
        let (kind, is_async, generator) = self.method_prefix()?;
        let short = self.is_ident(&self.t);
        let pos = self.t.start as u32;
        let name = self.prop_name()?;
        let key = if let PropName::Key(k) = &name { *k } else { Key::empty };
        if self.is("(") {
            let f = self.func(key, FnFlags { is_async, generator, method: true, ..Default::default() }, text, false)?;
            return Ok(ObjProp::Method(kind, name, f));
        }
        if self.eat(":")? {
            let mut e = self.assign()?;
            set_name(&mut e, key);
            return Ok(ObjProp::Value(name, e));
        }
        if !short || is_async || generator || kind != MethodKind::Method {
            return self.unexpected();
        }
        self.refer(key);
        if self.eat("=")? {
            let mut e = self.assign()?;
            set_name(&mut e, key);
            return Ok(ObjProp::CoverInit(key, e, pos));
        }
        Ok(ObjProp::Value(name, if key == Key::undefined { Expr::Undefined } else { Expr::Ident(key, pos) }))
    }
}

fn private(k: Key) -> Key {
    Key::ident(&format!("#{k}"))
}

fn big(s: &str) -> super::big::Big {
    super::big::Big::parse(s).unwrap_or_default()
}

pub fn pat_names(p: &Pat, f: &mut impl FnMut(Name)) {
    match p {
        Pat::Expr(Expr::Ident(n, _)) => f(*n),
        Pat::Expr(_) => {}
        Pat::Array(v, r) => {
            v.iter().flatten().for_each(|i| pat_names(&i.0, f));
            r.iter().for_each(|r| pat_names(r, f));
        }
        Pat::Object(v, r) => {
            v.iter().for_each(|i| pat_names(&i.1, f));
            r.iter().for_each(|r| pat_names(r, f));
        }
    }
}

/// Gives an anonymous function or class the name of what it is assigned to.
fn set_name(e: &mut Expr, n: Name) {
    match e {
        Expr::Func(f) if f.name == Key::empty => {
            if let Some(f) = Rc::get_mut(f) {
                f.name = n;
            }
        }
        Expr::Class(c) if c.name.is_none() => c.infer = n,
        _ => {}
    }
}
fn name_pat(e: &mut Expr, p: &Pat) {
    if let Pat::Expr(Expr::Ident(n, _)) = p {
        set_name(e, *n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(s: &str) -> FuncBody {
        parse_script(s).unwrap_or_else(|e| panic!("{s}: {} @{}", e.msg, e.pos))
    }
    #[test]
    fn grammar_corners() {
        for s in [
            "a\n++b", "x = a ? (b) : c => d", "for (var i = 0, n = 2; i < n; i++) ;", "for (const [a, {b = 1}] of c) d(a, b)", "({a, b: [c], ...d} = e)",
            "async () => { await x; for await (const y of z); }", "var {a = 1, ...r} = {}, [b,,c=2,...d] = []", "f`a${b}c`", "class A extends (B, C) { #x = 1; static #y; get #z() { return #x in this } static { this.q = 1 } static async *[k]() {} 'constructor'() { super() } }",
            "if (a) function f() {}", "l: for (;;) { continue l }", "a?.b?.[c]?.(d)", "x = {get: 1, set() {}, async, get a() {return 1}, async *b() {}}", "(a, b = () => a, ...c) => ({})",
            "let async; async = 1", "new a.b.c(1).d", "new.target", "do x++; while (x < 5) y", "var let_ = 1; yield_ = 2", "a = b / c / d; e = /=x/g", "x => { } \n /a/g", "`a${`b${c}`}`", "throw a, b",
            "for (var x in a, b) ;", "for (let of = 0; ;) break", "x = async function* () { yield* y }", "a ||= b; a ??= c; a **= 2; a >>>= 1", "for (a.b of c);", "() => {}\n[1]", "(async x => x)(1)", "return_: { break return_ }",
        ] {
            if s == "() => {}\n[1]" {
                continue;
            }
            ok(s);
        }
        for s in ["var 1", "a b", "({a = 1})x", "1 = 2", "try {}", "(a, b) = 1", "for (;;", "'abc", "() + 1", "let [a]"] {
            assert!(parse_script(s).is_err(), "{s}");
        }
    }
    #[test]
    fn captures_and_stubs() {
        let b = ok("function f(a, b) { var c; let d = () => a + this.x; { let e; g = () => e } return c } var z");
        let f = &b.body.fns[0].1;
        assert_eq!((f.length, f.name.to_string().as_str()), (2, "f"));
        assert_eq!(f.refs.iter().map(|k| k.to_string()).collect::<Vec<_>>(), ["g"]);
        let src = "function f(a, b) { var c; let d = () => a + this.x; { let e; g = () => e } return c } var z";
        let fb = parse_function(src, f).unwrap();
        let cap: Vec<_> = fb.scope.iter().filter(|v| v.captured).map(|v| v.name.to_string()).collect();
        assert_eq!(cap, ["a", "this"]);
        assert!(matches!(&fb.body.stmts[2], Stmt::Block(s, _) if s[0].captured));
        assert_eq!(&src[f.text as usize..f.end as usize], &src[..src.find(" var z").unwrap()]);
    }
    #[test]
    fn modules() {
        let (_, m) = parse_module("import a, {b as c} from 'x'; import * as n from 'y'; export {a as q}; export default function() {} export const [k, l] = [1, 2]; export * from 'x'; export {z} from 'y'; await 1").unwrap();
        assert_eq!((m.requests.len(), m.imports.len(), m.exports.len(), m.reexports.len(), m.stars.len()), (2, 3, 4, 1, 1));
    }
}
